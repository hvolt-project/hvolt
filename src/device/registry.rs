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
///
/// TCP rows come from the connected-target registry (see [`crate::device::tcp`]); they follow
/// the USB rows and are deduplicated against them and against the configured target, so one
/// address appears exactly once no matter which source knows it.
pub(crate) fn assemble_full(
    usb: Vec<DeviceEntry>,
    target: Option<&str>,
    tcp: Vec<DeviceEntry>,
) -> DeviceList {
    let target = target.map(str::to_string).filter(|text| !text.is_empty());
    let mut devices = usb;
    for entry in tcp {
        if !devices.iter().any(|device| device.serial == entry.serial) {
            devices.push(entry);
        }
    }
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

/// USB rows plus the persisted target: the listing shape before TCP discovery existed.
/// Only the tests name the two-source form; production always goes through `assemble_full`.
#[cfg(test)]
pub(crate) fn assemble(usb: Vec<DeviceEntry>, target: Option<&str>) -> DeviceList {
    assemble_full(usb, target, Vec::new())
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

/// Enumerate the USB bus, probe the TCP registry, and fold in the persisted target.
///
/// `device list` passes `probe = true`; `--no-probe` passes `false`, which lists the registry
/// without contacting it.
pub(crate) fn list_state_with_probe(probe: bool) -> DeviceList {
    let cfg = crate::sdk::manage::load_global_config();
    assemble_full(
        enumerate_entries(),
        Some(cfg.device_target.as_str()).filter(|text| !text.is_empty()),
        crate::device::tcp::discover(probe),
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

/// Print one listing: USB rows first, then the TCP registry rows, then the install target.
/// A configured target that is not a live device stays JSON-only (it was never in the text
/// listing); the rows printed here are devices some transport reports.
pub(crate) fn list_text(list: &DeviceList) {
    let usb: Vec<&DeviceEntry> = list
        .devices
        .iter()
        .filter(|device| device.source == "usb")
        .collect();
    // Only when there is no device at all: an empty USB set with a TCP device listed is not
    // "no device", and the line read as noise.
    if list.devices.is_empty() {
        println!("(no device)");
    }
    for device in usb {
        if std::env::var("HVOLT_USB_DEBUG").is_ok() {
            print_usb_detail(&device.serial);
        }
        println!(
            "{}\t\tUSB\t{}\t{}",
            device.serial, device.state, device.connection
        );
    }
    for device in list.devices.iter().filter(|device| device.source == "tcp") {
        println!(
            "{}\t\tTCP\t{}\t{}",
            device.serial, device.state, device.connection
        );
    }
    match &list.target {
        Some(target) => println!("install target: {target} (from ~/.hvolt/config.json)"),
        None => {
            println!("install target: (none set — run `hvolt device connect <serial|ip:port>`)")
        }
    }
}

/// `device connect`: the `tconn` path (real session, registry record, install target).
pub fn connect(addr: &str) {
    match crate::device::tcp::tconn(Some(addr), None, false) {
        Ok(report) => {
            println!("✓ connected {}", report.addr);
            if !report.version.is_empty() {
                println!("  daemon: {}", report.version);
            }
            if let Some(target) = report.target {
                println!("  install target: {target}");
            }
        }
        Err(e) => crate::support::cli::fail("DEVICE.TRANSPORT", e),
    }
}

// `hvolt device remote` retired with the CLI migration: the cross-machine ssh/scp deploy
// helpers in `target.rs` stay `#![allow(dead_code)]` for the topology they document.

#[cfg(test)]
mod list_tests {
    use super::{assemble, assemble_full, verbose_lines, DeviceEntry, DeviceList};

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

    fn tcp(addr: &str, state: &str) -> DeviceEntry {
        DeviceEntry {
            serial: addr.to_string(),
            state: state.to_string(),
            transport: "TCP".to_string(),
            connection: addr.to_string(),
            description: "registered TCP connection".to_string(),
            source: "tcp".to_string(),
        }
    }

    #[test]
    fn tcp_rows_follow_usb_rows() {
        let list = assemble_full(
            vec![usb("3DK")],
            None,
            vec![tcp("10.0.0.2:8710", "Connected")],
        );
        assert_eq!(list.devices.len(), 2);
        assert_eq!(list.devices[0].source, "usb");
        assert_eq!(list.devices[1].source, "tcp");
        assert_eq!(list.devices[1].transport, "TCP");
        assert_eq!(list.devices[1].state, "Connected");
    }

    #[test]
    fn a_probed_tcp_row_wins_over_the_config_row() {
        let list = assemble_full(
            Vec::new(),
            Some("10.0.0.2:8710"),
            vec![tcp("10.0.0.2:8710", "Connected")],
        );
        assert_eq!(list.devices.len(), 1, "one address, one row");
        assert_eq!(list.devices[0].state, "Connected");
        assert_eq!(list.devices[0].source, "tcp");
        assert_eq!(list.target.as_deref(), Some("10.0.0.2:8710"));
    }

    #[test]
    fn a_serial_named_by_both_usb_and_tcp_appears_once() {
        let list = assemble_full(vec![usb("3DK")], None, vec![tcp("3DK", "Connected")]);
        assert_eq!(list.devices.len(), 1);
        assert_eq!(list.devices[0].source, "usb");
    }
}
