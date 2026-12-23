//! Whether this Mac is on a network at all (`NetworkInterface.GetIsNetworkAvailable`):
//! some interface other than loopback is up, running and has an address. The offline
//! queue reads it before every pass; nothing is sent to find out.
//!
//! And the proxy the system is set to use ([`system_proxy`]).

#[cfg(unix)]
use std::net::IpAddr;

/// One address of an interface, as `getifaddrs` lists it: the interface's flags and the
/// address, when it is an IPv4 or IPv6 one.
#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InterfaceAddress {
    pub flags: libc::c_int,
    pub address: Option<IpAddr>,
}

/// Whether one of these addresses is a network to be on. A link-local IPv6 address
/// (`fe80::/10`) does not count: every Mac keeps interfaces up with only such an address
/// when it is on no network at all (the system's tunnels `utun0`..., AirDrop's `awdl0`
/// and `llw0`), and Windows leaves tunnels out of the same question.
#[cfg(unix)]
pub fn available(addresses: &[InterfaceAddress]) -> bool {
    addresses.iter().any(|entry| {
        let flags = entry.flags;
        let up = flags & libc::IFF_UP != 0 && flags & libc::IFF_RUNNING != 0;
        let loopback = flags & libc::IFF_LOOPBACK != 0;
        let reaches = match entry.address {
            Some(IpAddr::V4(v4)) => !v4.is_unspecified() && !v4.is_loopback(),
            Some(IpAddr::V6(v6)) => {
                !v6.is_unspecified() && !v6.is_loopback() && !v6.is_unicast_link_local()
            }
            None => false,
        };
        up && !loopback && reaches
    })
}

/// True when an interface that is not loopback is up, running and has an IPv4 or IPv6
/// address. When the system cannot be asked, the answer is yes: attempting and failing
/// is a better wrong guess than waiting for ever on a question nobody answered.
pub fn network_available() -> bool {
    #[cfg(unix)]
    {
        let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
        // SAFETY: getifaddrs fills `list` with a linked list we free below; every node is
        // only read while the list is alive.
        if unsafe { libc::getifaddrs(&mut list) } != 0 {
            return true;
        }
        let mut addresses = Vec::new();
        let mut node = list;
        while !node.is_null() {
            // SAFETY: `node` is a valid element of the list getifaddrs returned.
            let entry = unsafe { &*node };
            addresses.push(InterfaceAddress {
                flags: entry.ifa_flags as libc::c_int,
                // SAFETY: ifa_addr is null or points at a sockaddr of the family it names.
                address: unsafe { ip_address(entry.ifa_addr) },
            });
            node = entry.ifa_next;
        }
        // SAFETY: `list` came from getifaddrs and is freed exactly once.
        unsafe { libc::freeifaddrs(list) };
        available(&addresses)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// The IPv4 or IPv6 address a `sockaddr` holds.
///
/// # Safety
/// `address` is null or points at a `sockaddr` as long as its family says.
#[cfg(unix)]
unsafe fn ip_address(address: *const libc::sockaddr) -> Option<IpAddr> {
    if address.is_null() {
        return None;
    }
    // SAFETY: the caller's promise.
    let family = unsafe { (*address).sa_family } as libc::c_int;
    if family == libc::AF_INET {
        // SAFETY: an AF_INET sockaddr is a sockaddr_in.
        let v4 = unsafe { &*(address as *const libc::sockaddr_in) };
        Some(IpAddr::from(u32::from_be(v4.sin_addr.s_addr).to_be_bytes()))
    } else if family == libc::AF_INET6 {
        // SAFETY: an AF_INET6 sockaddr is a sockaddr_in6.
        let v6 = unsafe { &*(address as *const libc::sockaddr_in6) };
        Some(IpAddr::from(v6.sin6_addr.s6_addr))
    } else {
        None
    }
}

/// The proxy this Mac uses for `url` (System Settings > Network > Details > Proxies), asked
/// the way every other app asks: the exceptions listed there are followed by the system.
/// `scheme://host:port`, or `None` for a direct connection.
///
/// A proxy that a script picks (automatic configuration, WPAD) is not found: running the
/// script takes a run loop and a network request of its own.
pub fn system_proxy(url: &str) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        cf_network::proxy_for(url)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = url;
        None
    }
}

#[cfg(target_os = "macos")]
mod cf_network {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, NSURL};

    /// `CFDictionaryRef` and `CFArrayRef` are bridged to these classes.
    type Settings = NSDictionary<NSString, AnyObject>;

    #[link(name = "CFNetwork", kind = "framework")]
    unsafe extern "C" {
        /// Returned retained ("Copy"), or null.
        fn CFNetworkCopySystemProxySettings() -> *mut Settings;
        /// Returned retained ("Copy"); the best proxy first.
        fn CFNetworkCopyProxiesForURL(url: &NSURL, settings: &Settings) -> *mut NSArray<Settings>;

        static kCFProxyTypeKey: &'static NSString;
        static kCFProxyHostNameKey: &'static NSString;
        static kCFProxyPortNumberKey: &'static NSString;
        static kCFProxyTypeHTTP: &'static NSString;
        static kCFProxyTypeHTTPS: &'static NSString;
        static kCFProxyTypeSOCKS: &'static NSString;
    }

    pub fn proxy_for(url: &str) -> Option<String> {
        // Called on the app's network threads, which have no pool of their own.
        objc2::rc::autoreleasepool(|_| {
            // SAFETY: no arguments; the result is ours to release, or null.
            let settings = unsafe { Retained::from_raw(CFNetworkCopySystemProxySettings()) }?;
            pick(url, &settings)
        })
    }

    /// The first proxy of the kinds this app speaks. A direct connection listed before it
    /// is the system's answer for an exception.
    pub fn pick(url: &str, settings: &Settings) -> Option<String> {
        let url = NSURL::URLWithString(&NSString::from_str(url))?;
        // SAFETY: both are alive for the call; the result is ours to release, or null.
        let proxies = unsafe { Retained::from_raw(CFNetworkCopyProxiesForURL(&url, settings)) }?;
        let first = proxies.iter().next()?;
        // SAFETY: constants of the framework linked above.
        let (kind, host, port, http, https, socks) = unsafe {
            (
                kCFProxyTypeKey,
                kCFProxyHostNameKey,
                kCFProxyPortNumberKey,
                kCFProxyTypeHTTP,
                kCFProxyTypeHTTPS,
                kCFProxyTypeSOCKS,
            )
        };
        let text = |key: &NSString| {
            first
                .objectForKey(key)?
                .downcast::<NSString>()
                .ok()
                .map(|value| value.to_string())
        };
        let kind = text(kind)?;
        // An "HTTPS proxy" is the one for https addresses; it is itself spoken to in http.
        let scheme = if kind == http.to_string() || kind == https.to_string() {
            "http"
        } else if kind == socks.to_string() {
            "socks5"
        } else {
            return None;
        };
        let port = first.objectForKey(port)?.downcast::<NSNumber>().ok()?;
        Some(format!("{scheme}://{}:{}", text(host)?, port.as_i64()))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn asking_does_not_crash() {
        // Whatever the machine's state, the call answers.
        let _ = super::network_available();
        let _ = super::system_proxy("https://example.com/");
        assert_eq!(super::system_proxy("no address"), None);
    }

    /// What System Settings write, read the way the system reads it.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_systems_proxy_with_its_exceptions() {
        use objc2::runtime::AnyObject;
        use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};

        let string = |text: &str| -> objc2::rc::Retained<AnyObject> {
            NSString::from_str(text).into_super().into()
        };
        let number = |value: i32| -> objc2::rc::Retained<AnyObject> {
            NSNumber::new_i32(value).into_super().into_super().into()
        };
        let list = |texts: &[&str]| -> objc2::rc::Retained<AnyObject> {
            let texts: Vec<_> = texts.iter().map(|t| NSString::from_str(t)).collect();
            NSArray::from_retained_slice(&texts).into_super().into()
        };
        let settings = |entries: Vec<(&str, objc2::rc::Retained<AnyObject>)>| {
            let keys: Vec<_> = entries.iter().map(|(k, _)| NSString::from_str(k)).collect();
            let keys: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
            let values: Vec<_> = entries.into_iter().map(|(_, v)| v).collect();
            NSDictionary::from_retained_objects(&keys, &values)
        };
        let ask = |entries: Vec<(&str, objc2::rc::Retained<AnyObject>)>, url: &str| {
            super::cf_network::pick(url, &settings(entries))
        };
        let web = || {
            vec![
                ("HTTPSEnable", number(1)),
                ("HTTPSProxy", string("proxy.example.com")),
                ("HTTPSPort", number(3128)),
                ("ExceptionsList", list(&["*.corp.example", "10.0.0.0/8"])),
            ]
        };
        assert_eq!(
            ask(web(), "https://files.example.com/").as_deref(),
            Some("http://proxy.example.com:3128")
        );
        assert_eq!(ask(web(), "http://files.example.com/"), None);
        assert_eq!(ask(web(), "https://a.corp.example/"), None);
        assert_eq!(ask(vec![], "https://files.example.com/"), None);
        let socks = vec![
            ("SOCKSEnable", number(1)),
            ("SOCKSProxy", string("127.0.0.1")),
            ("SOCKSPort", number(1080)),
        ];
        assert_eq!(
            ask(socks, "https://files.example.com/").as_deref(),
            Some("socks5://127.0.0.1:1080")
        );
    }

    #[cfg(unix)]
    mod addresses {
        use super::super::*;

        const UP: libc::c_int = libc::IFF_UP | libc::IFF_RUNNING;

        fn entry(flags: libc::c_int, address: &str) -> InterfaceAddress {
            InterfaceAddress {
                flags,
                address: address.parse().ok(),
            }
        }

        /// A Mac with Wi-Fi and Ethernet off still has interfaces that are up, running
        /// and addressed: the system's tunnels (`utun0`...), AirDrop's `awdl0` and
        /// `llw0`. They carry only link-local IPv6 addresses (`fe80::/10`), which reach
        /// no network (upstream does not count tunnels either).
        #[test]
        fn link_local_addresses_are_no_network() {
            let offline = [
                entry(UP | libc::IFF_LOOPBACK, "127.0.0.1"),
                entry(UP | libc::IFF_LOOPBACK, "::1"),
                entry(UP | libc::IFF_LOOPBACK, "fe80::1"),
                entry(UP | libc::IFF_POINTOPOINT, "fe80::1294:b263:1332:3533"),
                entry(UP | libc::IFF_BROADCAST, "fe80::4bc:9eff:fe5f:1e09"),
                entry(libc::IFF_UP | libc::IFF_BROADCAST, "192.168.1.20"),
                entry(UP | libc::IFF_BROADCAST, ""),
            ];
            assert!(!available(&offline));

            let with = |address: &str| {
                let mut list = offline.to_vec();
                list.push(entry(UP | libc::IFF_BROADCAST, address));
                available(&list)
            };
            assert!(with("192.168.1.20"));
            assert!(with("2a02:a311:4040::1"));
            // A self-assigned IPv4 address: the adapter is up (Windows says so too).
            assert!(with("169.254.12.7"));
        }
    }
}
