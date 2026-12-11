//! aes67-eeectl: read (and optionally clear) the PHY's Energy-Efficient
//! Ethernet state through the kernel's ethtool ioctl.
//!
//! The Android image on the Z9X has no ethtool binary and the dwmac driver
//! exposes no eee sysfs files, so EEE -- the classic "hold packets for tens of
//! milliseconds, then flush them all" mechanism -- cannot be inspected or
//! switched off from userspace without this. SIOCETHTOOL is a plain ioctl, so a
//! few dozen lines are enough.

use std::io::Write;

const SIOCETHTOOL: libc::c_int = 0x8946;
const SIOCGMIIPHY: libc::c_int = 0x8947;
const SIOCGMIIREG: libc::c_int = 0x8948;
const ETHTOOL_GEEE: u32 = 0x0000_003b;
const ETHTOOL_SEEE: u32 = 0x0000_003a;

/// struct ethtool_eee, uapi/linux/ethtool.h: cmd, supported, advertised,
/// lp_advertised, eee_active, eee_enabled, tx_lpi_enabled, tx_lpi_timer,
/// reserved[2].
const WORDS: usize = 10;

fn field(words: &[u32; WORDS], index: usize) -> u32 {
    words[index]
}

fn describe(words: &[u32; WORDS]) {
    let name = |v: u32, bit: u32, label: &str| {
        if v & (1 << bit) != 0 {
            format!("{label} ")
        } else {
            String::new()
        }
    };
    let supported = field(words, 1);
    let mut modes = String::new();
    for (bit, label) in [
        (1u32, "100TX"),
        (2, "1000TX"),
        (4, "10G"),
        (5, "10GBT"),
        (8, "2500"),
        (9, "5000"),
    ] {
        modes.push_str(&name(supported, bit - 1, label));
    }
    println!(
        "eee_supported=0x{supported:08x} ({modes})\n\
         eee_advertised=0x{:08x}\n\
         eee_lp_advertised=0x{:08x}\n\
         eee_active={}\n\
         eee_enabled={}\n\
         tx_lpi_enabled={}\n\
         tx_lpi_timer={}us",
        field(words, 2),
        field(words, 3),
        field(words, 4),
        field(words, 5),
        field(words, 6),
        field(words, 7),
    );
}

fn ioctl_eee(fd: libc::c_int, cmd: u32, words: &mut [u32; WORDS]) -> std::io::Result<()> {
    words[0] = cmd;
    let mut request = libc::ifreq {
        ifr_name: [0; libc::IFNAMSIZ],
        ifr_ifru: libc::__c_anonymous_ifr_ifru {
            ifru_data: words.as_mut_ptr() as *mut libc::c_char,
        },
    };
    for (slot, byte) in request.ifr_name.iter_mut().zip(b"eth0".iter()) {
        *slot = *byte as libc::c_char;
    }
    let rc = unsafe { libc::ioctl(fd, SIOCETHTOOL, &mut request) };
    if rc < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}


/// struct mii_ioctl_data: phy_id, reg_num, val_in, val_out (all u16).
#[repr(C)]
#[derive(Default)]
struct MiiIoctl {
    phy_id: u16,
    reg_num: u16,
    val_in: u16,
    val_out: u16,
}

fn ifreq(name: &str, data: *mut libc::c_char) -> libc::ifreq {
    let mut request = libc::ifreq {
        ifr_name: [0; libc::IFNAMSIZ],
        ifr_ifru: libc::__c_anonymous_ifr_ifru { ifru_data: data },
    };
    for (slot, byte) in request.ifr_name.iter_mut().zip(name.as_bytes().iter()) {
        *slot = *byte as libc::c_char;
    }
    request
}

fn mdio_read(fd: libc::c_int, phy: u16, reg: u16) -> std::io::Result<u16> {
    let mut io = MiiIoctl {
        phy_id: phy,
        reg_num: reg,
        ..Default::default()
    };
    let mut request = ifreq("eth0", &mut io as *mut MiiIoctl as *mut libc::c_char);
    let rc = unsafe { libc::ioctl(fd, SIOCGMIIREG, &mut request) };
    if rc < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(io.val_out)
}

fn phy_addr(fd: libc::c_int) -> std::io::Result<u16> {
    let mut io = MiiIoctl::default();
    let mut request = ifreq("eth0", &mut io as *mut MiiIoctl as *mut libc::c_char);
    let rc = unsafe { libc::ioctl(fd, SIOCGMIIPHY, &mut request) };
    if rc < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(io.phy_id)
}

/// Registers that describe Energy-Efficient Ethernet directly.
///   0x00 BMCR   0x01 BMSR   0x0F EEE capability (MMD 7 via 0x0D/0x0E)
///   0x3D        EEE advertisement (RTL8211F: 0x3C..0x3F are MMD7 registers)
fn dump_phy(fd: libc::c_int) -> std::io::Result<()> {
    let phy = phy_addr(fd)?;
    let id1 = mdio_read(fd, phy, 0x02)?;
    let id2 = mdio_read(fd, phy, 0x03)?;
    println!("--- phy: addr {phy}, id 0x{id1:04x}{id2:04x}");
    for reg in [0x00u16, 0x01, 0x04, 0x05, 0x09, 0x0f] {
        match mdio_read(fd, phy, reg) {
            Ok(v) => println!("  reg 0x{reg:02x} = 0x{v:04x}"),
            Err(err) => println!("  reg 0x{reg:02x} = <{err}>"),
        }
    }
    // MMD 7 (EEE) through the indirect access registers.
    for mmd_reg in [0x3cu16, 0x3d] {
        let _ = mdio_read(fd, phy, 0x0d);
        let mut request = MiiIoctl {
            phy_id: phy,
            reg_num: 0x0d,
            val_in: 7,
            ..Default::default()
        };
        let mut req = ifreq("eth0", &mut request as *mut MiiIoctl as *mut libc::c_char);
        let _ = unsafe { libc::ioctl(fd, 0x8949, &mut req) };
        let mut request = MiiIoctl {
            phy_id: phy,
            reg_num: 0x0e,
            val_in: mmd_reg,
            ..Default::default()
        };
        let mut req = ifreq("eth0", &mut request as *mut MiiIoctl as *mut libc::c_char);
        let _ = unsafe { libc::ioctl(fd, 0x8949, &mut req) };
        let _ = mdio_read(fd, phy, 0x0d);
        match mdio_read(fd, phy, 0x0e) {
            Ok(v) => println!("  mmd7 0x{mmd_reg:02x} = 0x{v:04x}"),
            Err(err) => println!("  mmd7 0x{mmd_reg:02x} = <{err}>"),
        }
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let disable = args.iter().any(|a| a == "--off");
    let fd = match unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0) } {
        fd if fd >= 0 => fd,
        _ => {
            eprintln!("socket: {}", std::io::Error::last_os_error());
            std::process::exit(1);
        }
    };
    let mut words = [0u32; WORDS];
    if let Err(err) = ioctl_eee(fd, ETHTOOL_GEEE, &mut words) {
        eprintln!("ETHTOOL_GEEE not supported here: {err}");
        if let Err(err) = dump_phy(fd) {
            eprintln!("MDIO also unavailable: {err}");
            std::process::exit(3);
        }
        if !disable {
            return;
        }
        eprintln!("(no ethtool EEE ioctl; MDIO read only)");
        std::process::exit(3);
    }
    println!("--- current:");
    describe(&words);
    if disable {
        if field(&words, 5) == 0 {
            println!("eee_enabled already 0; nothing to do");
            return;
        }
        // Copy the advertised mask and clear only the enable bit, exactly what
        // `ethtool --set-eee eth0 eee off` does.
        words[0] = ETHTOOL_SEEE;
        words[5] = 0;
        words[6] = 0; // tx_lpi_enabled
        if let Err(err) = ioctl_eee(fd, ETHTOOL_SEEE, &mut words) {
            eprintln!("ETHTOOL_SEEE failed: {err}");
            std::process::exit(4);
        }
        let mut after = [0u32; WORDS];
        if ioctl_eee(fd, ETHTOOL_GEEE, &mut after).is_ok() {
            println!("--- after:");
            describe(&after);
        }
    }
    let _ = std::io::stdout().flush();
}