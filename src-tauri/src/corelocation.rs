//! Location on macOS: Core Location (`CLLocationManager`). The first request shows the system's
//! own permission question (the text comes from `NSLocationUsageDescription` in Info.plist);
//! afterwards macOS remembers the answer (System Settings → Privacy & Security → Location
//! Services). Used by "my location" (`location::locate`) and by live navigation (`nav::gps`).
//!
//! Core Location delivers its updates on the run loop of the thread that created the manager.
//! Callers here are plain worker threads, so the manager is created on the calling thread and
//! that thread's run loop is run in short slices while waiting; no delegate is needed: the
//! manager's `location` property always holds the newest fix.
use std::time::{Duration, Instant};

use anyhow::bail;
use objc2::rc::Retained;
use objc2_core_foundation::{kCFRunLoopDefaultMode, CFRunLoop};
use objc2_core_location::{kCLLocationAccuracyBest, CLAuthorizationStatus, CLLocation, CLLocationManager};

/// One position: `(lon, lat)`, accuracy, heading and speed when Core Location knows them.
pub struct Reading {
    pub lon: f64,
    pub lat: f64,
    pub accuracy_m: Option<f64>,
    pub heading: Option<f64>,
    pub speed_mps: Option<f64>,
    /// Seconds since the epoch of the fix (tells a new fix from the one already returned).
    pub at: f64,
}

pub struct Client {
    mgr: Retained<CLLocationManager>,
}

#[allow(deprecated)] // the instance `authorizationStatus` needs macOS 11; the app supports 10.15
fn status() -> CLAuthorizationStatus {
    unsafe { CLLocationManager::authorizationStatus_class() }
}

fn denied(s: CLAuthorizationStatus) -> bool {
    s == CLAuthorizationStatus::Denied || s == CLAuthorizationStatus::Restricted
}

/// Run this thread's run loop for a moment (Core Location's callbacks land here). A run loop
/// without sources returns at once, hence the sleep that keeps this from spinning.
fn pump(slice: Duration) {
    let t0 = Instant::now();
    let _ = CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, slice.as_secs_f64(), false);
    if let Some(rest) = slice.checked_sub(t0.elapsed()) {
        std::thread::sleep(rest);
    }
}

fn reading(l: &CLLocation) -> Option<Reading> {
    unsafe {
        let c = l.coordinate();
        let acc = l.horizontalAccuracy();
        // a negative horizontal accuracy means the coordinate is not valid
        if !(c.longitude.is_finite() && c.latitude.is_finite()) || acc < 0.0 {
            return None;
        }
        let course = l.course();
        let speed = l.speed();
        Some(Reading {
            lon: c.longitude,
            lat: c.latitude,
            accuracy_m: Some(acc).filter(|a| a.is_finite() && *a > 0.0),
            heading: Some(course).filter(|h| h.is_finite() && *h >= 0.0),
            speed_mps: Some(speed).filter(|s| s.is_finite() && *s >= 0.0),
            at: l.timestamp().timeIntervalSince1970(),
        })
    }
}

impl Client {
    /// Start location updates on this thread. Errors: `LOCATION_DENIED` (the user said no, or
    /// a policy forbids it), `LOCATION_UNAVAILABLE` (Location Services are switched off).
    pub fn start() -> anyhow::Result<Self> {
        if denied(status()) {
            bail!("LOCATION_DENIED");
        }
        if !unsafe { CLLocationManager::locationServicesEnabled_class() } {
            log::warn!("Location Services are switched off (System Settings → Privacy & Security)");
            bail!("LOCATION_UNAVAILABLE");
        }
        let mgr = unsafe { CLLocationManager::new() };
        unsafe {
            mgr.setDesiredAccuracy(kCLLocationAccuracyBest);
            // the first time: the system asks the user (the answer arrives on this run loop)
            if status() == CLAuthorizationStatus::NotDetermined {
                mgr.requestWhenInUseAuthorization();
            }
            mgr.startUpdatingLocation();
        }
        Ok(Self { mgr })
    }

    /// Wait up to `timeout` for a fix newer than `after` (seconds since the epoch) and no older
    /// than `max_age`. While the user still has the permission question open the wait goes on
    /// (up to two minutes): answering it is part of getting the first fix.
    pub fn wait(&self, timeout: Duration, max_age: Duration, after: f64) -> anyhow::Result<Reading> {
        let t0 = Instant::now();
        let mut deadline = timeout;
        loop {
            let st = status();
            if denied(st) {
                bail!("LOCATION_DENIED");
            }
            if st == CLAuthorizationStatus::NotDetermined {
                deadline = deadline.max(Duration::from_secs(120));
            }
            if let Some(r) = unsafe { self.mgr.location() }.as_deref().and_then(reading) {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
                if r.at > after && now - r.at <= max_age.as_secs_f64() {
                    return Ok(r);
                }
            }
            if t0.elapsed() >= deadline {
                bail!("LOCATION_UNAVAILABLE");
            }
            pump(Duration::from_millis(100));
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        unsafe { self.mgr.stopUpdatingLocation() };
    }
}
