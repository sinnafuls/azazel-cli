//! Who is signed in: pairing links, devices, and the limits on guessing.
//!
//! Only SHA-256 hashes of secrets and tokens are kept, in memory. Nothing is written to disk, so a
//! restart signs every device out.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::Access;
use crate::limits::{Clock, Window, client_key, since_epoch};

const MINUTE: Duration = Duration::from_secs(60);
/// Failed pairings one address may make a minute, and all addresses together.
const PER_ADDRESS: usize = 5;
const IN_ALL: usize = 20;
/// Wrong machine codes all addresses together may send a minute. Far above [`IN_ALL`], so that a
/// stranger cannot keep the owner from pairing a machine. A code is one of 32^8 (about 1.1e12) and
/// lasts ten minutes: 60,000 guesses in that time find a given code with a chance of 5.5e-8.
const MACHINE_IN_ALL: usize = 6000;
/// Failures in a row after which every link is void.
const VOID_AFTER: u32 = 10;

/// A signed-in browser or program.
#[derive(Debug, Clone)]
pub(crate) struct Device {
    /// Names it in counts and logs; not a secret.
    pub id: String,
    pub access: Access,
    pub paired: SystemTime,
    pub expires: SystemTime,
    /// Cancelled when the device is signed out, revoked or expires.
    pub cancel: CancellationToken,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PairError {
    /// The secret is unknown, was used, or has expired.
    Invalid,
    /// Too many failures; try later.
    TooMany,
}

struct PendingLink {
    access: Access,
    expires: SystemTime,
}

#[derive(Default)]
struct Inner {
    links: HashMap<String, PendingLink>,
    devices: HashMap<String, Device>,
    per_address: HashMap<IpAddr, Window>,
    all: Option<Window>,
    in_a_row: u32,
    /// Failed machine pairings, counted apart from browser pairings.
    machine_address: HashMap<IpAddr, Window>,
    machine_all: Option<Window>,
}

pub(crate) struct Auth {
    clock: Arc<dyn Clock>,
    inner: Mutex<Inner>,
    link_ttl: Duration,
    device_ttl: Duration,
}

/// Whether `from` and everyone together are still under their limits of failures.
fn open(
    per_address: &mut HashMap<IpAddr, Window>,
    all: &mut Option<Window>,
    in_all: usize,
    from: IpAddr,
    at: Duration,
) -> bool {
    all.get_or_insert_with(|| Window::new(MINUTE, in_all)).open(at)
        && per_address.get_mut(&from).is_none_or(|window| window.open(at))
}

/// Counts a failure of `from`. Only failures are kept, so that a refused request leaves nothing
/// behind, and addresses whose failures are over are dropped.
fn count(
    per_address: &mut HashMap<IpAddr, Window>,
    all: &mut Option<Window>,
    in_all: usize,
    from: IpAddr,
    at: Duration,
) {
    all.get_or_insert_with(|| Window::new(MINUTE, in_all)).record(at);
    per_address.retain(|_, window| !window.is_idle(at));
    per_address
        .entry(from)
        .or_insert_with(|| Window::new(MINUTE, PER_ADDRESS))
        .record(at);
}

fn hash(secret: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(secret.as_bytes()))
}

fn random() -> String {
    URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
}

impl Auth {
    pub fn new(clock: Arc<dyn Clock>, link_ttl: Duration, device_ttl: Duration) -> Auth {
        Auth {
            clock,
            inner: Mutex::new(Inner::default()),
            link_ttl,
            device_ttl,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn now(&self) -> SystemTime {
        self.clock.now()
    }

    /// A new single-use secret and when it stops working.
    pub fn mint_link(&self, access: Access) -> (String, SystemTime) {
        let secret = random();
        let expires = self.clock.now() + self.link_ttl;
        self.lock()
            .links
            .insert(hash(&secret), PendingLink { access, expires });
        (secret, expires)
    }

    /// Turns a pairing secret into a device and its token.
    pub fn pair(&self, secret: &str, from: IpAddr) -> Result<(String, Device), PairError> {
        let now = self.clock.now();
        let at = since_epoch(now);
        let from = client_key(from);
        let mut guard = self.lock();
        let inner = &mut *guard;
        inner.links.retain(|_, link| link.expires > now);
        if !open(&mut inner.per_address, &mut inner.all, IN_ALL, from, at) {
            return Err(PairError::TooMany);
        }
        let Some(link) = inner.links.remove(&hash(secret)) else {
            count(&mut inner.per_address, &mut inner.all, IN_ALL, from, at);
            inner.in_a_row += 1;
            if inner.in_a_row >= VOID_AFTER {
                inner.links.clear();
                // The count starts again for the links made after these.
                inner.in_a_row = 0;
            }
            return Err(PairError::Invalid);
        };
        inner.in_a_row = 0;
        let token = random();
        let digest = hash(&token);
        let device = Device {
            id: digest.chars().take(10).collect(),
            access: link.access,
            paired: now,
            expires: now + self.device_ttl,
            cancel: CancellationToken::new(),
        };
        inner.devices.insert(digest, device.clone());
        Ok((token, device))
    }

    /// Whether `from` may try a machine code now.
    pub fn machine_open(&self, from: IpAddr) -> bool {
        let at = since_epoch(self.clock.now());
        let mut guard = self.lock();
        let inner = &mut *guard;
        let from = client_key(from);
        open(
            &mut inner.machine_address,
            &mut inner.machine_all,
            MACHINE_IN_ALL,
            from,
            at,
        )
    }

    /// Counts a machine code that did not work.
    pub fn machine_failed(&self, from: IpAddr) {
        let at = since_epoch(self.clock.now());
        let mut guard = self.lock();
        let inner = &mut *guard;
        let from = client_key(from);
        count(
            &mut inner.machine_address,
            &mut inner.machine_all,
            MACHINE_IN_ALL,
            from,
            at,
        );
    }

    /// The device a token belongs to, while it is signed in.
    pub fn device(&self, token: &str) -> Option<Device> {
        let now = self.clock.now();
        let digest = hash(token);
        let mut inner = self.lock();
        let device = inner.devices.get(&digest)?;
        if device.expires <= now {
            device.cancel.cancel();
            inner.devices.remove(&digest);
            return None;
        }
        Some(device.clone())
    }

    /// Every device that is signed in, the one paired first at the top. Tokens are not kept, so
    /// none can be given out.
    pub fn devices(&self) -> Vec<Device> {
        let now = self.clock.now();
        let mut devices: Vec<Device> = self
            .lock()
            .devices
            .values()
            .filter(|device| device.expires > now)
            .cloned()
            .collect();
        devices.sort_by_key(|device| device.paired);
        devices
    }

    pub fn sign_out(&self, token: &str) {
        if let Some(device) = self.lock().devices.remove(&hash(token)) {
            device.cancel.cancel();
        }
    }

    /// Signs every device out and voids every link.
    pub fn revoke_all(&self) {
        let mut inner = self.lock();
        for device in inner.devices.values() {
            device.cancel.cancel();
        }
        inner.devices.clear();
        inner.links.clear();
        inner.in_a_row = 0;
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;
    use crate::testing::FakeClock;

    const ME: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

    fn auth() -> (Auth, Arc<FakeClock>) {
        let clock = Arc::new(FakeClock::default());
        let auth = Auth::new(
            clock.clone(),
            Duration::from_secs(15 * 60),
            Duration::from_secs(24 * 3600),
        );
        (auth, clock)
    }

    #[test]
    fn a_link_pairs_one_device_once() {
        let (auth, _) = auth();
        let (secret, _) = auth.mint_link(Access::Control);
        let (token, device) = auth.pair(&secret, ME).unwrap();
        assert_eq!(device.access, Access::Control);
        assert_eq!(auth.device(&token).unwrap().id, device.id);
        assert_eq!(auth.pair(&secret, ME).unwrap_err(), PairError::Invalid);
    }

    #[test]
    fn a_link_expires_and_so_does_a_device() {
        let (auth, clock) = auth();
        let (stale, _) = auth.mint_link(Access::View);
        clock.advance(Duration::from_secs(15 * 60));
        assert_eq!(auth.pair(&stale, ME).unwrap_err(), PairError::Invalid);
        let (secret, _) = auth.mint_link(Access::View);
        let (token, device) = auth.pair(&secret, ME).unwrap();
        clock.advance(Duration::from_secs(24 * 3600 - 1));
        assert!(auth.device(&token).is_some());
        clock.advance(Duration::from_secs(1));
        assert!(auth.device(&token).is_none());
        assert!(device.cancel.is_cancelled());
    }

    #[test]
    fn revoking_signs_every_device_out_and_voids_the_links() {
        let (auth, _) = auth();
        let (secret, _) = auth.mint_link(Access::Control);
        let (token, device) = auth.pair(&secret, ME).unwrap();
        let (open, _) = auth.mint_link(Access::View);
        auth.revoke_all();
        assert!(auth.device(&token).is_none() && device.cancel.is_cancelled());
        assert_eq!(auth.pair(&open, ME).unwrap_err(), PairError::Invalid);
    }

    #[test]
    fn five_failures_a_minute_stop_an_address_even_with_the_right_secret() {
        let (auth, clock) = auth();
        let (secret, _) = auth.mint_link(Access::Control);
        for _ in 0..5 {
            assert_eq!(auth.pair("wrong", ME).unwrap_err(), PairError::Invalid);
        }
        assert_eq!(auth.pair(&secret, ME).unwrap_err(), PairError::TooMany);
        let elsewhere = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2));
        assert!(auth.pair(&secret, elsewhere).is_ok());
        clock.advance(MINUTE);
        assert_eq!(auth.pair("wrong", ME).unwrap_err(), PairError::Invalid);
    }

    #[test]
    fn twenty_failures_a_minute_from_anywhere_stop_everyone() {
        let (auth, _) = auth();
        for n in 0..20u8 {
            let from = IpAddr::V4(Ipv4Addr::new(10, 0, 1, n));
            assert_eq!(auth.pair("wrong", from).unwrap_err(), PairError::Invalid);
        }
        let (secret, _) = auth.mint_link(Access::Control);
        let late = IpAddr::V4(Ipv4Addr::new(10, 0, 2, 1));
        assert_eq!(auth.pair(&secret, late).unwrap_err(), PairError::TooMany);
    }

    #[test]
    fn ten_failures_in_a_row_void_the_links_that_were_open() {
        let (auth, clock) = auth();
        let (secret, _) = auth.mint_link(Access::Control);
        for n in 0..10u8 {
            // Spread out, so that no rate limit is what stops the pairing.
            clock.advance(Duration::from_secs(30));
            let from = IpAddr::V4(Ipv4Addr::new(10, 0, 3, n));
            assert_eq!(auth.pair("wrong", from).unwrap_err(), PairError::Invalid);
        }
        clock.advance(MINUTE);
        assert_eq!(auth.pair(&secret, ME).unwrap_err(), PairError::Invalid);
        let (fresh, _) = auth.mint_link(Access::Control);
        assert!(auth.pair(&fresh, ME).is_ok());
    }

    #[test]
    fn a_link_made_after_the_links_were_voided_survives_a_wrong_guess() {
        let (auth, clock) = auth();
        for _ in 0..10 {
            clock.advance(Duration::from_secs(30));
            assert_eq!(auth.pair("wrong", ME).unwrap_err(), PairError::Invalid);
        }
        clock.advance(MINUTE);
        let (fresh, _) = auth.mint_link(Access::Control);
        assert_eq!(auth.pair("wrong", ME).unwrap_err(), PairError::Invalid);
        assert!(auth.pair(&fresh, ME).is_ok());
    }

    #[test]
    fn the_addresses_of_a_v6_64_share_one_limit_and_refusals_keep_nothing() {
        let (auth, clock) = auth();
        let at = |n: u16| -> IpAddr { format!("2001:db8:1:2::{n:x}").parse().unwrap() };
        for n in 1..=5 {
            assert_eq!(auth.pair("wrong", at(n)).unwrap_err(), PairError::Invalid);
            auth.machine_failed(at(n));
        }
        assert_eq!(auth.pair("wrong", at(9)).unwrap_err(), PairError::TooMany);
        assert!(!auth.machine_open(at(9)));
        // Refused and merely asking: neither is remembered.
        for n in 0..50u8 {
            let other = IpAddr::V4(Ipv4Addr::new(10, 9, 0, n));
            assert!(auth.machine_open(other));
        }
        for n in 0..15u8 {
            let _ = auth.pair("wrong", IpAddr::V4(Ipv4Addr::new(10, 8, 0, n)));
        }
        for n in 0..50u8 {
            let late = IpAddr::V4(Ipv4Addr::new(10, 7, 0, n));
            assert_eq!(auth.pair("wrong", late).unwrap_err(), PairError::TooMany);
        }
        assert_eq!(auth.lock().per_address.len(), 16);
        assert_eq!(auth.lock().machine_address.len(), 1);
        clock.advance(MINUTE);
        auth.machine_failed(ME);
        assert_eq!(auth.lock().machine_address.len(), 1);
    }

    #[test]
    fn strangers_guessing_machine_codes_do_not_stop_the_owner() {
        let (auth, _) = auth();
        for n in 0..200u8 {
            auth.machine_failed(IpAddr::V4(Ipv4Addr::new(10, 0, 4, n)));
        }
        assert!(auth.machine_open(ME));
    }
}
