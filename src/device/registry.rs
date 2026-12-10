// device: manage connected devices. USB devices are enumerated natively
// (nusb, HDCD bulk interface); the chosen install target is persisted via
// target.rs semantics.

/// Debug detail dump of every interface on the HDCD device (class/subclass).
///
/// `nusb` does not build for ohos, and the embedder build omits the `usb` feature, so the
/// function only exists where the transport does.
#[cfg(feature = "usb")]
fn print_usb_detail(serial: &str) {
    use nusb::MaybeFuture;
    if let Ok(list) = nusb::list_devices().wait() {
        for d in list.filter(|d| d.serial_number() == Some(serial)) {
            for i in d.interfaces() {
                println!(
                    "  iface {}: class=0x{:02x} subclass=0x{:02x} protocol=0x{:02x}",
                    i.interface_number(),
                    i.class(),
                    i.subclass(),
                    i.protocol()
                );
            }
        }
    }
}

/// One device row: enumerated over USB or taken from the persisted install target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeviceEntry {
    pub serial: String,
    /// `Connected` for a live USB device, `Configured` for a persisted target nobody probed.
    pub state: String,
    /// `USB` or `TCP`.
    pub transport: String,
    /// The legacy text column: `localhost` for USB, `target` for a configured address.
    pub connection: String,
    pub description: String,
    /// `usb` or `config`.
    pub source: String,
}

/// The whole answer of `device list`: rows plus the persisted target (if any).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DeviceList {
    pub devices: Vec<DeviceEntry>,
    pub target: Option<String>,
}

/// Pure assembly so the CLI and the tests share one rule: a configured target appears as a
/// `Configured` row unless the same serial was already enumerated.
pub(crate) fn assemble(usb: Vec<DeviceEntry>, target: Option<&str>) -> DeviceList {
    let target = target.map(str::to_string).filter(|text| !text.is_empty());
    let mut devices = usb;
    if let Some(addr) = &target {
        if !devices.iter().any(|device| &device.serial == addr) {
            devices.push(DeviceEntry {
                serial: addr.clone(),
                state: "Configured".to_string(),
                transport: if addr.contains(':') { "TCP" } else { "USB" }.to_string(),
                connection: "target".to_string(),
                description: "persisted install target (not probed)".to_string(),
                source: "config".to_string(),
            });
        }
    }
    DeviceList { devices, target }
}

#[cfg(feature = "usb")]
fn enumerate_entries() -> Vec<DeviceEntry> {
    crate::device::usb::enumerate_hdcd()
        .into_iter()
        .map(|device| DeviceEntry {
            serial: device.serial,
            state: "Connected".to_string(),
            transport: "USB".to_string(),
            connection: "localhost".to_string(),
            description: "HDCD USB device".to_string(),
            source: "usb".to_string(),
        })
        .collect()
}

#[cfg(not(feature = "usb"))]
fn enumerate_entries() -> Vec<DeviceEntry> {
    Vec::new()
}

/// Enumerate the USB bus and fold in the persisted target.
pub(crate) fn list_state() -> DeviceList {
    let cfg = crate::sdk::manage::load_global_config();
    assemble(
        enumerate_entries(),
        Some(cfg.device_target.as_str()).filter(|text| !text.is_empty()),
    )
}

/// Extra `-v` lines: one per row plus the target; the default text output is unchanged.
pub(crate) fn verbose_lines(list: &DeviceList) -> Vec<String> {
    let mut lines = Vec::new();
    for device in &list.devices {
        lines.push(format!(
            "  {}\ttransport={} state={} connection={} source={} ({})",
            device.serial,
            device.transport,
            device.state,
            device.connection,
            device.source,
            device.description
        ));
    }
    lines.push(match &list.target {
        Some(target) => format!("  install target: {target}"),
        None => "  install target: (none set)".to_string(),
    });
    lines
}

pub fn list() {
    // Native USB enumeration (nusb): HDCD interfaces over bulk endpoints.
    // No external hdc is spawned.
    #[cfg(feature = "usb")]
    {
        let usb = crate::device::usb::enumerate_hdcd();
        if usb.is_empty() {
            println!("(no device over USB)");
        } else {
            for d in &usb {
                if std::env::var("HVOLT_USB_DEBUG").is_ok() {
                    print_usb_detail(&d.serial);
                }
                println!("{}\t\tUSB\tConnected\tlocalhost", d.serial);
            }
        }
    }
    // Embedder build (ohos): the IDE reaches its own hdcd over TCP and there is no USB host
    // stack to enumerate on, so the list starts from the persisted target.
    #[cfg(not(feature = "usb"))]
    println!("(USB transport not built in; targets come from ~/.hvolt/config.json)");
    let cfg = crate::sdk::manage::load_global_config();
    if !cfg.device_target.is_empty() {
        println!(
            "install target: {} (from ~/.hvolt/config.json)",
            cfg.device_target
        );
    } else {
        println!("install target: (none set — run `hvolt device connect <serial|ip:port>`)");
    }
}

/// TCP connect and/or record serial as the persistent install target.
pub fn connect(addr: &str) {
    crate::device::target::connect_and_save(addr).unwrap_or_else(|e| {
        eprintln!("✗ Failed to connect: {}", e);
        crate::support::cli_exit(1);
    });
}

// `hvolt device remote` retired with the CLI migration: the cross-machine ssh/scp deploy
// helpers in `target.rs` stay `#![allow(dead_code)]` for the topology they document.

#[cfg(test)]
mod list_tests {
    use super::{assemble, verbose_lines, DeviceEntry, DeviceList};

    fn usb(serial: &str) -> DeviceEntry {
        DeviceEntry {
            serial: serial.to_string(),
            state: "Connected".to_string(),
            transport: "USB".to_string(),
            connection: "localhost".to_string(),
            description: "HDCD USB device".to_string(),
            source: "usb".to_string(),
        }
    }

    #[test]
    fn no_devices_and_no_target_is_an_empty_list() {
        let list = assemble(Vec::new(), None);
        assert_eq!(list, DeviceList::default());
        assert!(verbose_lines(&list)
            .iter()
            .any(|line| line.contains("(none set)")));
    }

    #[test]
    fn an_empty_target_string_is_treated_as_no_target() {
        let list = assemble(vec![usb("A")], Some(""));
        assert_eq!(list.devices.len(), 1);
        assert_eq!(list.target, None);
    }

    #[test]
    fn a_configured_tcp_target_appears_as_its_own_row() {
        let list = assemble(vec![usb("3DK")], Some("127.0.0.1:5555"));
        assert_eq!(list.devices.len(), 2);
        let row = &list.devices[1];
        assert_eq!(row.serial, "127.0.0.1:5555");
        assert_eq!(row.state, "Configured");
        assert_eq!(row.transport, "TCP");
        assert_eq!(row.connection, "target");
        assert_eq!(row.source, "config");
        assert_eq!(list.target.as_deref(), Some("127.0.0.1:5555"));
        let lines = verbose_lines(&list);
        assert!(lines
            .iter()
            .any(|line| line.contains("transport=TCP") && line.contains("state=Configured")));
        assert!(lines
            .iter()
            .any(|line| line.contains("install target: 127.0.0.1:5555")));
    }

    #[test]
    fn a_target_that_is_already_enumerated_is_not_duplicated() {
        let list = assemble(vec![usb("3DK0124929000096")], Some("3DK0124929000096"));
        assert_eq!(list.devices.len(), 1);
        assert_eq!(list.devices[0].state, "Connected");
        assert_eq!(list.devices[0].source, "usb");
    }
}
