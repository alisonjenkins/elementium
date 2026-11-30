//! The host's [`NetworkWatch`]: says when an address that carries traffic came or went.
//!
//! Wi-Fi dropping or coming back, a different access point, a VPN going up or down: each
//! gives or takes an address, and connections made over the old one go quiet without
//! closing. The OS reports every interface change; [`Reachable`] keeps only the ones that
//! matter for that, so container bridges coming and going do not reconnect a call.

use std::collections::BTreeSet;
use std::net::IpAddr;

use elementium_platform::{BoxAny, NetworkChangeSink, NetworkWatch, NetworkWatchError};

/// Interface name prefixes of bridges and virtual links that carry only local traffic
/// (containers, VMs). Their addresses come and go as containers start; none of the app's
/// connections run over them.
const LOCAL_ONLY_PREFIXES: &[&str] = &[
    "docker", "veth", "br-", "virbr", "vnet", "cni", "flannel", "lxc", "lxd", "podman", "vmnet",
    "vboxnet",
];

/// The addresses the host can reach the internet from, by interface: the part of the
/// network state whose change can break a connection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reachable(BTreeSet<(String, IpAddr)>);

impl Reachable {
    /// Keeps the addresses of `interfaces` that can carry the app's traffic: not loopback, not
    /// link-local, not on a local-only bridge.
    #[must_use]
    pub fn from_interfaces<'a>(
        interfaces: impl IntoIterator<Item = (&'a str, &'a [IpAddr])>,
    ) -> Self {
        let mut kept = BTreeSet::new();
        for (name, addresses) in interfaces {
            if LOCAL_ONLY_PREFIXES
                .iter()
                .any(|prefix| name.starts_with(prefix))
            {
                continue;
            }
            for address in addresses {
                if carries_traffic(address) {
                    kept.insert((name.to_owned(), *address));
                }
            }
        }
        Self(kept)
    }

    /// The interfaces that changed in a way that can break a connection: one that started or
    /// stopped carrying traffic, or one that lost an address. An interface that only gained
    /// one more address (a fresh IPv6 privacy address, say) changed nothing for connections
    /// already open, so it is left out. Names only, for the log: an address says where the
    /// user is.
    #[must_use]
    pub fn changed_interfaces(&self, next: &Self) -> Vec<String> {
        let names = |state: &Self| -> BTreeSet<String> {
            state.0.iter().map(|(name, _)| name.clone()).collect()
        };
        let (before, after) = (names(self), names(next));
        let mut changed: BTreeSet<String> = before.symmetric_difference(&after).cloned().collect();
        changed.extend(self.0.difference(&next.0).map(|(name, _)| name.clone()));
        changed.into_iter().collect()
    }

    /// How many addresses are kept.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether no address can carry traffic: the host is offline.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Whether `address` can carry traffic off this host.
const fn carries_traffic(address: &IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => !v4.is_loopback() && !v4.is_link_local() && !v4.is_unspecified(),
        IpAddr::V6(v6) => !v6.is_loopback() && !v6.is_unicast_link_local() && !v6.is_unspecified(),
    }
}

/// Folds OS updates into changes of [`Reachable`]: the first state is the baseline, and
/// later ones report only when what is reachable differs.
#[derive(Debug, Default)]
pub struct ChangeFilter {
    last: Option<Reachable>,
}

impl ChangeFilter {
    /// Takes the new state; returns the interfaces that changed, or `None` when nothing that
    /// matters did (or this is the first state seen).
    pub fn update(&mut self, next: Reachable) -> Option<Vec<String>> {
        let previous = self.last.replace(next);
        let next = self.last.as_ref()?;
        let changed = previous?.changed_interfaces(next);
        (!changed.is_empty()).then_some(changed)
    }
}

/// The OS's interface change notifications, filtered to [`Reachable`] changes.
#[derive(Debug, Default, Clone, Copy)]
pub struct OsNetworkWatch;

#[cfg(not(target_arch = "wasm32"))]
impl NetworkWatch for OsNetworkWatch {
    fn watch(&self, on_change: NetworkChangeSink) -> Result<BoxAny, NetworkWatchError> {
        let mut filter = ChangeFilter::default();
        let handle = netwatcher::watch_interfaces_with_callback(move |update| {
            let addresses: Vec<(String, Vec<IpAddr>)> = update
                .interfaces
                .values()
                .map(|interface| {
                    (
                        interface.name.clone(),
                        interface.ips.iter().map(|record| record.ip).collect(),
                    )
                })
                .collect();
            let next = Reachable::from_interfaces(
                addresses
                    .iter()
                    .map(|(name, ips)| (name.as_str(), ips.as_slice())),
            );
            let offline = next.is_empty();
            let reachable = next.len();
            if let Some(interfaces) = filter.update(next) {
                tracing::info!(?interfaces, reachable, offline, "the network changed");
                on_change();
            }
        })
        .map_err(|error| NetworkWatchError::Unavailable(Box::new(error)))?;
        // The handle is `Send` but not `Sync`; the guard only needs to be dropped.
        Ok(Box::new(std::sync::Mutex::new(handle)))
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, Ipv6Addr};

    use super::*;

    const WIFI: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20));
    const VPN: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 64, 0, 2));

    fn state(interfaces: &[(&str, &[IpAddr])]) -> Reachable {
        Reachable::from_interfaces(interfaces.iter().copied())
    }

    #[test]
    fn loopback_link_local_and_container_bridges_are_ignored() {
        let reachable = state(&[
            (
                "lo",
                &[
                    IpAddr::V4(Ipv4Addr::LOCALHOST),
                    IpAddr::V6(Ipv6Addr::LOCALHOST),
                ],
            ),
            (
                "wlan0",
                &[WIFI, IpAddr::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1))],
            ),
            ("docker0", &[IpAddr::V4(Ipv4Addr::new(172, 17, 0, 1))]),
            ("br-3f2a", &[IpAddr::V4(Ipv4Addr::new(172, 18, 0, 1))]),
            ("veth12ab", &[IpAddr::V4(Ipv4Addr::new(169, 254, 3, 4))]),
        ]);
        assert_eq!(reachable, state(&[("wlan0", &[WIFI])]));
    }

    #[test]
    fn the_first_state_is_the_baseline_not_a_change() {
        let mut filter = ChangeFilter::default();
        assert_eq!(filter.update(state(&[("wlan0", &[WIFI])])), None);
    }

    #[test]
    fn wifi_dropping_and_coming_back_are_changes() {
        let mut filter = ChangeFilter::default();
        filter.update(state(&[("wlan0", &[WIFI])]));
        assert_eq!(filter.update(state(&[])), Some(vec!["wlan0".to_owned()]));
        assert_eq!(
            filter.update(state(&[("wlan0", &[WIFI])])),
            Some(vec!["wlan0".to_owned()])
        );
    }

    #[test]
    fn a_vpn_coming_up_is_a_change() {
        let mut filter = ChangeFilter::default();
        filter.update(state(&[("wlan0", &[WIFI])]));
        assert_eq!(
            filter.update(state(&[("wlan0", &[WIFI]), ("wg0", &[VPN])])),
            Some(vec!["wg0".to_owned()])
        );
    }

    #[test]
    fn a_container_starting_is_not_a_change() {
        let mut filter = ChangeFilter::default();
        filter.update(state(&[("wlan0", &[WIFI])]));
        assert_eq!(
            filter.update(state(&[
                ("wlan0", &[WIFI]),
                ("docker0", &[IpAddr::V4(Ipv4Addr::new(172, 17, 0, 1))]),
            ])),
            None
        );
    }

    #[test]
    fn a_new_address_beside_the_old_ones_is_not_a_change() {
        let temporary = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 1, 0, 0, 0, 0x99));
        let mut filter = ChangeFilter::default();
        filter.update(state(&[("wlan0", &[WIFI])]));
        assert_eq!(filter.update(state(&[("wlan0", &[WIFI, temporary])])), None);
    }

    #[test]
    fn a_new_address_after_losing_the_old_one_is_a_change() {
        let other_network = IpAddr::V4(Ipv4Addr::new(10, 1, 1, 7));
        let mut filter = ChangeFilter::default();
        filter.update(state(&[("wlan0", &[WIFI])]));
        assert_eq!(
            filter.update(state(&[("wlan0", &[other_network])])),
            Some(vec!["wlan0".to_owned()])
        );
    }

    #[test]
    fn an_update_with_nothing_new_is_not_a_change() {
        let mut filter = ChangeFilter::default();
        filter.update(state(&[("wlan0", &[WIFI])]));
        assert_eq!(filter.update(state(&[("wlan0", &[WIFI])])), None);
    }

    #[test]
    fn the_log_names_interfaces_never_addresses() {
        let before = state(&[("wlan0", &[WIFI])]);
        let after = state(&[("wg0", &[VPN])]);
        let changed = before.changed_interfaces(&after);
        assert_eq!(changed, ["wg0", "wlan0"]);
        assert!(changed.iter().all(|name| !name.contains('.')));
    }
}
