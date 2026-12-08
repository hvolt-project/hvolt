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
