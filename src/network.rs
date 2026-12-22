use std::net::{Ipv4Addr, SocketAddr, UdpSocket};

use if_addrs::IfAddr;

#[derive(Clone, Debug, PartialEq)]
pub struct Address {
    pub name: String,
    pub ip: Ipv4Addr,
}

/// Every address a phone could reach this pc on, most likely one first.
pub fn local_addresses() -> Vec<Address> {
    let found = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|interface| match interface.addr {
            IfAddr::V4(ref v4) => Some(Address {
                ip: v4.ip,
                name: interface.name,
            }),
            IfAddr::V6(_) => None,
        })
        .collect();
    rank(found, default_route())
}

/// The address used to reach the internet, which is almost always the one on
/// the router's network. Connecting a udp socket sends nothing.
fn default_route() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:53").ok()?;
    match socket.local_addr().ok()? {
        SocketAddr::V4(v4) => Some(*v4.ip()),
        SocketAddr::V6(_) => None,
    }
}

fn rank(mut found: Vec<Address>, default: Option<Ipv4Addr>) -> Vec<Address> {
    found.retain(|a| !a.ip.is_loopback() && !a.ip.is_link_local() && !a.ip.is_unspecified());
    found.sort_by_key(|a| {
        (
            Some(a.ip) != default,
            is_virtual(&a.name),
            !a.ip.is_private(),
        )
    });
    found
}

/// Adapters made by wsl, hyper-v and virtual machines, which phones can't see.
fn is_virtual(name: &str) -> bool {
    let name = name.to_lowercase();
    ["vethernet", "virtual", "vmware", "wsl", "docker"]
        .iter()
        .any(|word| name.contains(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(name: &str, ip: [u8; 4]) -> Address {
        Address {
            name: name.into(),
            ip: ip.into(),
        }
    }

    #[test]
    fn puts_default_route_first_and_virtual_last() {
        let ranked = rank(
            vec![
                address("vEthernet (WSL)", [172, 23, 160, 1]),
                address("Wi-Fi", [169, 254, 153, 26]),
                address("Loopback", [127, 0, 0, 1]),
                address("Ethernet 6", [192, 168, 56, 1]),
                address("Ethernet", [10, 0, 0, 5]),
            ],
            Some([10, 0, 0, 5].into()),
        );
        let names: Vec<_> = ranked.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Ethernet", "Ethernet 6", "vEthernet (WSL)"]);
    }

    #[test]
    fn works_without_internet() {
        let ranked = rank(vec![address("Wi-Fi", [192, 168, 1, 4])], None);
        assert_eq!(ranked.len(), 1);
    }
}
