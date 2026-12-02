use futures_lite::future::block_on;
use nusb::transfer::{ControlIn, ControlOut, ControlType, Direction, EndpointType, Recipient};
use nusb::{Device, DeviceInfo, Interface};

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct WinUsbDongleSummary {
    pub detected: bool,
    pub description: String,
    pub vid: u16,
    pub pid: u16,
}

fn is_bt_hci_device(dev: &DeviceInfo) -> bool {
    (dev.class() == 0xE0 && dev.subclass() == 0x01 && dev.protocol() == 0x01)
        || dev
            .interfaces()
            .any(|i| i.class() == 0xE0 && i.subclass() == 0x01 && i.protocol() == 0x01)
}

fn device_label(dev: &DeviceInfo) -> String {
    dev.product_string()
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("USB BT {:04X}:{:04X}", dev.vendor_id(), dev.product_id()))
}

/// Scans ALL USB Bluetooth HCI controllers (Class 0xE0/0x01/0x01), skipping those
/// bound to the OS inbox Bluetooth driver, until one openable via WinUSB is found.
pub fn scan_winusb_dongle() -> WinUsbDongleSummary {
    let Ok(list) = nusb::list_devices() else {
        return WinUsbDongleSummary {
            detected: false,
            description: String::from("USB enumeration unavailable"),
            vid: 0,
            pid: 0,
        };
    };

    let mut fallback: Option<(String, u16, u16)> = None;

    for dev in list {
        if !is_bt_hci_device(&dev) {
            continue;
        }
        let label = device_label(&dev);
        if let Ok(opened) = dev.open() {
            if opened.claim_interface(0).is_ok() {
                return WinUsbDongleSummary {
                    detected: true,
                    description: format!(
                        "WinUSB Ready: {label} ({:04X}:{:04X})",
                        dev.vendor_id(),
                        dev.product_id()
                    ),
                    vid: dev.vendor_id(),
                    pid: dev.product_id(),
                };
            }
        }
        if fallback.is_none() {
            fallback = Some((label, dev.vendor_id(), dev.product_id()));
        }
    }

    if let Some((label, vid, pid)) = fallback {
        return WinUsbDongleSummary {
            detected: false,
            description: format!(
                "Found BT USB ({label}) — bind 2nd dongle to WinUSB via Zadig for AVRCP/codecs"
            ),
            vid,
            pid,
        };
    }

    WinUsbDongleSummary {
        detected: false,
        description: String::from("No 2nd WinUSB Bluetooth dongle detected (using Windows Native)"),
        vid: 0,
        pid: 0,
    }
}

pub struct UsbBtTransport {
    _device: Device,
    iface: Interface,
    pub evt_ep: u8,
    pub evt_max_pkt: usize,
    pub acl_in_ep: u8,
    pub acl_in_max_pkt: usize,
    pub acl_out_ep: u8,
}

impl UsbBtTransport {
    pub fn open_first() -> Result<Self, String> {
        let list = nusb::list_devices().map_err(|e| format!("USB scan failed: {e}"))?;

        let mut last_err: Option<String> = None;
        for info in list {
            if !is_bt_hci_device(&info) {
                continue;
            }
            let device = match info.open() {
                Ok(d) => d,
                Err(e) => {
                    last_err = Some(format!(
                        "Cannot open {} ({:04X}:{:04X}): {e}",
                        device_label(&info),
                        info.vendor_id(),
                        info.product_id()
                    ));
                    continue;
                }
            };
            let iface = match device.claim_interface(0) {
                Ok(i) => i,
                Err(e) => {
                    last_err = Some(format!(
                        "Cannot claim interface 0 on {}: {e}",
                        device_label(&info)
                    ));
                    continue;
                }
            };

            let (mut evt_ep, mut evt_max_pkt) = (0x81u8, 16usize);
            let (mut acl_in_ep, mut acl_in_max_pkt) = (0x82u8, 64usize);
            let mut acl_out_ep = 0x02u8;

            if let Ok(cfg) = device.active_configuration() {
                if let Some(alt0) = cfg
                    .interface_alt_settings()
                    .find(|a| a.interface_number() == 0 && a.alternate_setting() == 0)
                {
                    for ep in alt0.endpoints() {
                        match (ep.direction(), ep.transfer_type()) {
                            (Direction::In, EndpointType::Interrupt) => {
                                evt_ep = ep.address();
                                evt_max_pkt = ep.max_packet_size().max(8);
                            }
                            (Direction::In, EndpointType::Bulk) => {
                                acl_in_ep = ep.address();
                                acl_in_max_pkt = ep.max_packet_size().max(16);
                            }
                            (Direction::Out, EndpointType::Bulk) => {
                                acl_out_ep = ep.address();
                            }
                            _ => {}
                        }
                    }
                }
            }

            return Ok(Self {
                _device: device,
                iface,
                evt_ep,
                evt_max_pkt,
                acl_in_ep,
                acl_in_max_pkt,
                acl_out_ep,
            });
        }

        Err(last_err.unwrap_or_else(|| {
            String::from("No WinUSB Bluetooth dongle found (bind 2nd dongle via Zadig)")
        }))
    }

    pub fn clone_interface(&self) -> Interface {
        self.iface.clone()
    }

    pub fn send_hci_command(&self, opcode: u16, params: &[u8]) -> Result<(), String> {
        let mut pkt = Vec::with_capacity(3 + params.len());
        pkt.extend_from_slice(&opcode.to_le_bytes());
        pkt.push(params.len() as u8);
        pkt.extend_from_slice(params);

        let req = ControlOut {
            control_type: ControlType::Class,
            recipient: Recipient::Device,
            request: 0x00,
            value: 0x0000,
            index: 0x0000,
            data: &pkt,
        };
        let comp = block_on(self.iface.control_out(req));
        comp.status
            .map_err(|e| format!("USB HCI control_out failed: {e}"))?;
        Ok(())
    }

    pub fn send_acl_data(&self, handle: u16, l2cap_pdu: &[u8]) -> Result<(), String> {
        const MAX_ACL_CHUNK: usize = 512;
        if l2cap_pdu.is_empty() {
            return Ok(());
        }
        for (idx, chunk) in l2cap_pdu.chunks(MAX_ACL_CHUNK).enumerate() {
            let pb = if idx == 0 { 0x02u16 } else { 0x01u16 };
            let hdr = (handle & 0x0FFF) | (pb << 12);
            let mut pkt = Vec::with_capacity(4 + chunk.len());
            pkt.extend_from_slice(&hdr.to_le_bytes());
            pkt.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
            pkt.extend_from_slice(chunk);

            let comp = block_on(self.iface.bulk_out(self.acl_out_ep, pkt));
            comp.status
                .map_err(|e| format!("USB ACL bulk_out failed: {e}"))?;
        }
        Ok(())
    }

    #[allow(dead_code)]
    pub fn read_descriptor_dummy(&self) -> Result<Vec<u8>, String> {
        let req = ControlIn {
            control_type: ControlType::Standard,
            recipient: Recipient::Device,
            request: 0x06,
            value: 0x0100,
            index: 0,
            length: 18,
        };
        let comp = block_on(self.iface.control_in(req));
        comp.status.map_err(|e| format!("{e}"))?;
        Ok(comp.data)
    }
}

#[allow(dead_code)]
pub fn read_hci_event_once(iface: &Interface, evt_ep: u8, evt_max_pkt: usize) -> Result<Vec<u8>, String> {
    let mps = evt_max_pkt.max(8);
    let buf_len = ((260 + mps - 1) / mps) * mps;
    let comp = block_on(iface.interrupt_in(evt_ep, nusb::transfer::RequestBuffer::new(buf_len)));
    comp.status
        .map_err(|e| format!("USB HCI event interrupt_in failed: {e}"))?;
    Ok(comp.data)
}

#[allow(dead_code)]
pub fn read_acl_in_once(
    iface: &Interface,
    acl_in_ep: u8,
    acl_in_max_pkt: usize,
) -> Result<Vec<u8>, String> {
    let mps = acl_in_max_pkt.max(16);
    let buf_len = ((1024 + mps - 1) / mps) * mps;
    let comp = block_on(iface.bulk_in(acl_in_ep, nusb::transfer::RequestBuffer::new(buf_len)));
    comp.status
        .map_err(|e| format!("USB ACL bulk_in failed: {e}"))?;
    Ok(comp.data)
}
