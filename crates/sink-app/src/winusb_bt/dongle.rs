use futures_lite::future::block_on;
use nusb::transfer::{ControlIn, ControlOut, ControlType, Recipient};
use nusb::{Device, DeviceInfo, Interface};

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct WinUsbDongleSummary {
    pub detected: bool,
    pub description: String,
    pub vid: u16,
    pub pid: u16,
}

/// Scans USB devices via `nusb` looking for a Bluetooth USB HCI controller (Class 0xE0/0x01/0x01)
/// that can be opened with WinUSB.
pub fn scan_winusb_dongle() -> WinUsbDongleSummary {
    let Ok(list) = nusb::list_devices() else {
        return WinUsbDongleSummary {
            detected: false,
            description: String::from("USB enumeration unavailable"),
            vid: 0,
            pid: 0,
        };
    };

    for dev in list {
        let is_bt_class = dev.class() == 0xE0 && dev.subclass() == 0x01 && dev.protocol() == 0x01;
        let has_bt_iface = dev
            .interfaces()
            .any(|i| i.class() == 0xE0 && i.subclass() == 0x01 && i.protocol() == 0x01);

        if is_bt_class || has_bt_iface {
            let label = dev
                .product_string()
                .map(|s| s.to_string())
                .unwrap_or_else(|| {
                    format!("USB BT {:04X}:{:04X}", dev.vendor_id(), dev.product_id())
                });
            // Check whether WinUSB driver allows opening interface 0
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
            return WinUsbDongleSummary {
                detected: false,
                description: format!(
                    "Found BT USB ({label}) — bind to WinUSB via Zadig for 2nd-dongle codecs"
                ),
                vid: dev.vendor_id(),
                pid: dev.product_id(),
            };
        }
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

        let info: DeviceInfo = list
            .into_iter()
            .find(|dev| {
                (dev.class() == 0xE0 && dev.subclass() == 0x01 && dev.protocol() == 0x01)
                    || dev
                        .interfaces()
                        .any(|i| i.class() == 0xE0 && i.subclass() == 0x01 && i.protocol() == 0x01)
            })
            .ok_or_else(|| String::from("No USB Bluetooth HCI dongle found"))?;

        let device = info
            .open()
            .map_err(|e| format!("Cannot open dongle (bind WinUSB with Zadig): {e}"))?;
        let iface = device
            .claim_interface(0)
            .map_err(|e| format!("Cannot claim USB interface 0: {e}"))?;

        Ok(Self {
            _device: device,
            iface,
            evt_ep: 0x81,
            evt_max_pkt: 16,
            acl_in_ep: 0x82,
            acl_in_max_pkt: 64,
            acl_out_ep: 0x02,
        })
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
        let mut pkt = Vec::with_capacity(4 + l2cap_pdu.len());
        let hdr = (handle & 0x0FFF) | (0x02 << 12); // PB=10 (first non-flushable), BC=00
        pkt.extend_from_slice(&hdr.to_le_bytes());
        pkt.extend_from_slice(&(l2cap_pdu.len() as u16).to_le_bytes());
        pkt.extend_from_slice(l2cap_pdu);

        let comp = block_on(self.iface.bulk_out(self.acl_out_ep, pkt));
        comp.status
            .map_err(|e| format!("USB ACL bulk_out failed: {e}"))?;
        Ok(())
    }

    pub fn poll_hci_event(&self) -> Result<Vec<u8>, String> {
        // Windows WinUSB requires IN buffer length to be a multiple of endpoint max_packet_size
        let buf_len = ((260 + self.evt_max_pkt - 1) / self.evt_max_pkt) * self.evt_max_pkt;
        let comp = block_on(
            self.iface
                .interrupt_in(self.evt_ep, nusb::transfer::RequestBuffer::new(buf_len)),
        );
        comp.status
            .map_err(|e| format!("USB HCI event interrupt_in failed: {e}"))?;
        Ok(comp.data)
    }

    pub fn poll_acl_in(&self) -> Result<Vec<u8>, String> {
        let buf_len = ((1024 + self.acl_in_max_pkt - 1) / self.acl_in_max_pkt) * self.acl_in_max_pkt;
        let comp = block_on(
            self.iface
                .bulk_in(self.acl_in_ep, nusb::transfer::RequestBuffer::new(buf_len)),
        );
        comp.status
            .map_err(|e| format!("USB ACL bulk_in failed: {e}"))?;
        Ok(comp.data)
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
