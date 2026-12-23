//! Read-only Windows network change detection. The hash is comparable within
//! this process only. It excludes counters, lease timers and temporary IPv6s.
use anyhow::{Result, bail, ensure};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    net::IpAddr,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA, NO_ERROR},
    NetworkManagement::{IpHelper::*, Ndis::IfOperStatusUp},
    Networking::WinSock::{
        AF_INET, AF_INET6, AF_UNSPEC, IpSuffixOriginRandom, SOCKADDR_IN, SOCKADDR_IN6,
        SOCKET_ADDRESS,
    },
};

#[derive(Default, Hash, PartialEq, Eq, PartialOrd, Ord)]
struct Adapter {
    luid: u64,
    network: (u32, u16, u16, [u8; 8]),
    metrics: (u32, u32),
    addresses: Vec<(IpAddr, u8)>,
    gateways: Vec<IpAddr>,
    dns: Vec<IpAddr>,
}

impl Adapter {
    fn unicast(&mut self, ip: IpAddr, prefix: u8, transient: bool, random: bool) {
        if let IpAddr::V6(v6) = ip {
            if transient {
                return;
            }
            // Random suffixes also occur on stable SLAAC addresses. Keep the
            // network prefix so changes of network are still visible.
            if random {
                let bits = prefix.min(128);
                let mask = u128::MAX.checked_shl(128 - u32::from(bits)).unwrap_or(0);
                self.addresses
                    .push((IpAddr::V6((u128::from(v6) & mask).into()), bits));
                return;
            }
        }
        self.addresses.push((ip, prefix));
    }
}

// SAFETY: the caller owns a live GetAdaptersAddresses result containing this
// SOCKET_ADDRESS. WinSock encodes IPv4 and IPv6 bytes in network order.
unsafe fn ip(address: SOCKET_ADDRESS) -> Option<IpAddr> {
    let ptr = address.lpSockaddr;
    let len = usize::try_from(address.iSockaddrLength).ok()?;
    if ptr.is_null() || len < size_of::<u16>() {
        return None;
    }
    unsafe {
        match ptr.cast::<u16>().read_unaligned() {
            AF_INET if len >= size_of::<SOCKADDR_IN>() => {
                let v4 = ptr.cast::<SOCKADDR_IN>().read_unaligned();
                Some(IpAddr::from(v4.sin_addr.S_un.S_addr.to_ne_bytes()))
            }
            AF_INET6 if len >= size_of::<SOCKADDR_IN6>() => {
                let v6 = ptr.cast::<SOCKADDR_IN6>().read_unaligned();
                Some(IpAddr::from(v6.sin6_addr.u.Byte))
            }
            _ => None,
        }
    }
}

fn adapters() -> Result<Vec<Adapter>> {
    let flags = GAA_FLAG_INCLUDE_GATEWAYS
        | GAA_FLAG_SKIP_ANYCAST
        | GAA_FLAG_SKIP_MULTICAST
        | GAA_FLAG_SKIP_FRIENDLY_NAME;
    let mut bytes = 15_360u32;
    for _ in 0..4 {
        ensure!(
            (size_of::<IP_ADAPTER_ADDRESSES_LH>()..=16 * 1024 * 1024).contains(&(bytes as usize)),
            "网卡信息缓冲区大小异常"
        );
        // Typed storage guarantees alignment. The list must be traversed via
        // Next; the buffer is not an array of equally spaced adapters.
        let count = (bytes as usize).div_ceil(size_of::<IP_ADAPTER_ADDRESSES_LH>());
        let mut buffer = vec![std::mem::MaybeUninit::<IP_ADAPTER_ADDRESSES_LH>::zeroed(); count];
        let mut next = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        match unsafe { GetAdaptersAddresses(AF_UNSPEC.into(), flags, null(), next, &mut bytes) } {
            ERROR_BUFFER_OVERFLOW => continue,
            ERROR_NO_DATA => return Ok(Vec::new()),
            NO_ERROR => {}
            code => return Err(std::io::Error::from_raw_os_error(code as i32).into()),
        }

        let mut result = Vec::new();
        // SAFETY: success yields null-terminated lists in the live buffer.
        // Nothing mutates or reallocates it until all fields have been copied.
        unsafe {
            while let Some(entry) = next.as_ref() {
                next = entry.Next;
                if entry.OperStatus != IfOperStatusUp || entry.IfType == IF_TYPE_SOFTWARE_LOOPBACK {
                    continue;
                }
                let g = entry.NetworkGuid;
                let mut item = Adapter {
                    luid: entry.Luid.Value,
                    network: (g.data1, g.data2, g.data3, g.data4),
                    metrics: (entry.Ipv4Metric, entry.Ipv6Metric),
                    ..Default::default()
                };
                let mut node = entry.FirstUnicastAddress;
                while let Some(u) = node.as_ref() {
                    node = u.Next;
                    if let Some(addr) = ip(u.Address) {
                        item.unicast(
                            addr,
                            u.OnLinkPrefixLength,
                            u.Anonymous.Anonymous.Flags & IP_ADAPTER_ADDRESS_TRANSIENT != 0,
                            u.SuffixOrigin == IpSuffixOriginRandom,
                        );
                    }
                }
                let mut gateway = entry.FirstGatewayAddress;
                while let Some(g) = gateway.as_ref() {
                    gateway = g.Next;
                    item.gateways.extend(ip(g.Address));
                }
                let mut server = entry.FirstDnsServerAddress;
                while let Some(d) = server.as_ref() {
                    server = d.Next;
                    item.dns.extend(ip(d.Address));
                }
                result.push(item);
            }
        }
        return Ok(result);
    }
    bail!("网卡列表持续变更，请稍后重试")
}

// Interface metrics alone do not detect changes to default route preference.
type Route = (u64, u16, u32);
fn default_routes() -> Result<Vec<Route>> {
    let mut table = null_mut();
    let code = unsafe { GetIpForwardTable2(AF_UNSPEC, &mut table) };
    if code != NO_ERROR {
        return Err(std::io::Error::from_raw_os_error(code as i32).into());
    }
    ensure!(!table.is_null(), "无法读取默认路由表");
    let mut routes = Vec::new();
    // SAFETY: GetIpForwardTable2 owns the allocation until FreeMibTable.
    // Table is a variable-length tail array. Derive the pointer from the
    // original allocation, not a reference to the declared one-row array.
    unsafe {
        let first = (&raw const (*table).Table).cast::<MIB_IPFORWARD_ROW2>();
        for i in 0..(*table).NumEntries as usize {
            let row = first.add(i);
            if (*row).DestinationPrefix.PrefixLength == 0 {
                routes.push((
                    (*row).InterfaceLuid.Value,
                    (*row).DestinationPrefix.Prefix.si_family,
                    (*row).Metric,
                ));
            }
        }
        FreeMibTable(table.cast());
    }
    Ok(routes)
}

fn digest(mut adapters: Vec<Adapter>, mut routes: Vec<Route>) -> u64 {
    for link in &mut adapters {
        link.addresses.sort_unstable();
        link.addresses.dedup();
        link.gateways.sort_unstable();
        // DNS order is meaningful: swapping preferred and backup is a change.
    }
    adapters.sort_unstable();
    routes.sort_unstable();
    let mut hash = DefaultHasher::new();
    (adapters, routes).hash(&mut hash);
    hash.finish()
}

pub(crate) fn fingerprint() -> Result<u64> {
    Ok(digest(adapters()?, default_routes()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_windows_network_metadata() {
        fingerprint().unwrap();
    }

    #[test]
    fn ignores_order_and_privacy_address_rotation() {
        let mut a = Adapter::default();
        let mut b = Adapter::default();
        a.unicast("2001:db8::1".parse().unwrap(), 64, false, true);
        b.unicast("2001:db8::2".parse().unwrap(), 64, false, true);
        b.unicast("2001:db8::3".parse().unwrap(), 64, true, true);
        let extra = || Adapter {
            luid: 2,
            ..Default::default()
        };
        assert_eq!(
            digest(vec![a, extra()], vec![]),
            digest(vec![extra(), b], vec![])
        );
    }

    #[test]
    fn detects_dns_and_route_priority_changes() {
        let adapter = |dns: &str| Adapter {
            dns: vec![dns.parse().unwrap()],
            ..Default::default()
        };
        let base = digest(vec![adapter("192.0.2.1")], vec![(1, AF_INET, 2)]);
        assert_ne!(
            base,
            digest(vec![adapter("192.0.2.2")], vec![(1, AF_INET, 2)])
        );
        assert_ne!(
            base,
            digest(vec![adapter("192.0.2.1")], vec![(1, AF_INET, 3)])
        );
    }
}
