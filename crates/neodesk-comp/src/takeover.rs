// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Keep the screens on while `NeoDesk` takes them over.
//!
//! A laptop's panel may get power again only about half a second after it lost it, and both switching it off and
//! switching it on take a quarter of a second more. So `NeoDesk` leaves every screen that it will use as it is, when it
//! starts and when the user comes back from another virtual terminal, and switches off only the rest.

use std::collections::{HashMap, HashSet};
use std::io;

use smithay::reexports::drm::control::atomic::AtomicModeReq;
use smithay::reexports::drm::control::property::{self, RawValue};
use smithay::reexports::drm::control::{
    AtomicCommitFlags, Device as ControlDevice, PlaneType, RawResourceHandle, ResourceHandle, connector, crtc, plane,
};

/// Part of a graphics device whose properties can be changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Connector(connector::Handle),
    Crtc(crtc::Handle),
    Plane(plane::Handle),
}

/// A plane that shows something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Plane {
    handle: plane::Handle,
    crtc: crtc::Handle,
    /// The main picture of its CRTC, on a plane that no other CRTC can use. `NeoDesk` draws on that one itself.
    main_picture: bool,
}

/// What a graphics device shows at the moment.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Showing {
    /// Every connector that is in use, with the CRTC that drives it.
    connectors: Vec<(connector::Handle, crtc::Handle)>,
    /// Every CRTC with a mode, and whether it is switched on.
    crtcs: Vec<(crtc::Handle, bool)>,
    planes: Vec<Plane>,
}

impl Showing {
    /// Read the state of `device`, without the parts in `lent` that another program drives.
    fn read(device: &impl ControlDevice, lent: &HashSet<u32>) -> io::Result<Self> {
        let resources = device.resource_handles()?;
        let mut showing = Self::default();
        for &handle in resources.connectors().iter().filter(|&&c| !lent.contains(&c.into())) {
            let crtc = property_of(device, handle, "CRTC_ID")?.and_then(|(_, value)| handle_from(value));
            showing.connectors.extend(crtc.map(|crtc| (handle, crtc)));
        }
        for &handle in resources.crtcs().iter().filter(|&&c| !lent.contains(&c.into())) {
            if device.get_crtc(handle)?.mode().is_some() {
                let on = property_of(device, handle, "ACTIVE")?.is_some_and(|(_, value)| value != 0);
                showing.crtcs.push((handle, on));
            }
        }
        for handle in device.plane_handles()?.into_iter().filter(|&p| !lent.contains(&p.into())) {
            let info = device.get_plane(handle)?;
            let Some(crtc) = info.crtc() else { continue };
            let kind = property_of(device, handle, "type")?.map(|(_, value)| value);
            let main_picture = kind == Some(RawValue::from(PlaneType::Primary as u32))
                && resources.filter_crtcs(info.possible_crtcs()) == [crtc];
            showing.planes.push(Plane { handle, crtc, main_picture });
        }
        Ok(showing)
    }

    /// The CRTCs that stay on, each with its screen: the ones that are on and show their picture on a wanted screen.
    /// Where one CRTC drives two screens, the first keeps it, and the other gets a CRTC of its own later.
    fn screens_that_stay(
        &self,
        wanted: impl Fn(connector::Handle, crtc::Handle) -> bool,
    ) -> HashMap<crtc::Handle, connector::Handle> {
        let mut stay = HashMap::new();
        for &(screen, crtc) in &self.connectors {
            if self.crtcs.contains(&(crtc, true)) && wanted(screen, crtc) {
                stay.entry(crtc).or_insert(screen);
            }
        }
        stay
    }

    /// The properties to set, so that only the screens in `stay` are on, and each shows only its main picture.
    fn changes(&self, stay: &HashMap<crtc::Handle, connector::Handle>) -> Vec<(Part, &'static str, RawValue)> {
        let mut changes = Vec::new();
        for &(screen, crtc) in &self.connectors {
            if stay.get(&crtc) != Some(&screen) {
                changes.push((Part::Connector(screen), "CRTC_ID", 0));
            }
        }
        for plane in &self.planes {
            if !(plane.main_picture && stay.contains_key(&plane.crtc)) {
                changes.push((Part::Plane(plane.handle), "CRTC_ID", 0));
                changes.push((Part::Plane(plane.handle), "FB_ID", 0));
            }
        }
        for &(crtc, _) in &self.crtcs {
            if stay.contains_key(&crtc) {
                // Changes nothing, but tells the driver that the mode from the firmware or the console is now ours.
                // Without this, Intel's driver refuses our first picture.
                changes.push((Part::Crtc(crtc), "ACTIVE", 1));
            } else {
                changes.push((Part::Crtc(crtc), "ACTIVE", 0));
                changes.push((Part::Crtc(crtc), "MODE_ID", 0));
            }
        }
        changes
    }
}

fn handle_from<T: From<RawResourceHandle>>(value: RawValue) -> Option<T> {
    u32::try_from(value).ok().and_then(RawResourceHandle::new).map(T::from)
}

/// Find a property of `handle` by its name, with its value now.
pub(crate) fn property_of<T: ResourceHandle>(
    device: &impl ControlDevice,
    handle: T,
    name: &str,
) -> io::Result<Option<(property::Handle, RawValue)>> {
    for (property, value) in device.get_properties(handle)? {
        if device.get_property(property)?.name().to_bytes() == name.as_bytes() {
            return Ok(Some((property, value)));
        }
    }
    Ok(None)
}

/// Switch off everything on `device` except the screens that are `wanted` and already on. Returns those.
///
/// `lent` are the numbers of connectors, CRTCs, and planes that another program drives at the moment, such as a VR
/// headset's: they stay as they are.
///
/// # Errors
/// Returns what the driver said when it refuses this. Nothing has changed then.
pub(crate) fn keep_screens_on(
    device: &impl ControlDevice,
    lent: &HashSet<u32>,
    wanted: impl Fn(connector::Handle, crtc::Handle) -> bool,
) -> io::Result<Vec<connector::Handle>> {
    let showing = Showing::read(device, lent)?;
    let stay = showing.screens_that_stay(wanted);
    let mut request = AtomicModeReq::new();
    for (part, name, value) in showing.changes(&stay) {
        let (object, property) = match part {
            Part::Connector(handle) => (handle.into(), property_of(device, handle, name)?),
            Part::Crtc(handle) => (handle.into(), property_of(device, handle, name)?),
            Part::Plane(handle) => (handle.into(), property_of(device, handle, name)?),
        };
        let (property, _) = property.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, name))?;
        request.add_raw_property(object, property, value);
    }
    device.atomic_commit(AtomicCommitFlags::ALLOW_MODESET, request)?;
    Ok(stay.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PANEL: u32 = 10;
    const MONITOR: u32 = 11;
    const FIRST: u32 = 20;
    const SECOND: u32 = 21;

    fn handle<T: From<RawResourceHandle>>(number: u32) -> T {
        handle_from(number.into()).expect("a number that isn't zero")
    }

    fn plane(number: u32, crtc: u32, main_picture: bool) -> Plane {
        Plane { handle: handle(number), crtc: handle(crtc), main_picture }
    }

    /// A laptop with a monitor: each has a CRTC, and the console's picture is on both.
    fn laptop() -> Showing {
        Showing {
            connectors: vec![(handle(PANEL), handle(FIRST)), (handle(MONITOR), handle(SECOND))],
            crtcs: vec![(handle(FIRST), true), (handle(SECOND), true)],
            planes: vec![plane(30, FIRST, true), plane(31, SECOND, true)],
        }
    }

    #[test]
    fn screens_that_neodesk_uses_are_never_switched_off() {
        let showing = laptop();
        let stay = showing.screens_that_stay(|_, _| true);
        assert_eq!(stay.len(), 2);
        let changes = showing.changes(&stay);
        assert_eq!(
            changes,
            [(Part::Crtc(handle(FIRST)), "ACTIVE", 1), (Part::Crtc(handle(SECOND)), "ACTIVE", 1)],
            "both pictures stay, and nothing is switched off"
        );
    }

    #[test]
    fn a_screen_that_nobody_wants_is_switched_off_completely() {
        let showing = laptop();
        let stay = showing.screens_that_stay(|screen, _| screen == handle(PANEL));
        let changes = showing.changes(&stay);
        for change in [
            (Part::Connector(handle(MONITOR)), "CRTC_ID", 0),
            (Part::Plane(handle(31)), "CRTC_ID", 0),
            (Part::Plane(handle(31)), "FB_ID", 0),
            (Part::Crtc(handle(SECOND)), "ACTIVE", 0),
            (Part::Crtc(handle(SECOND)), "MODE_ID", 0),
            (Part::Crtc(handle(FIRST)), "ACTIVE", 1),
        ] {
            assert!(changes.contains(&change), "{change:?} in {changes:?}");
        }
        assert_eq!(changes.len(), 6);
    }

    #[test]
    fn a_leftover_cursor_goes_and_the_picture_under_it_stays() {
        let mut showing = laptop();
        showing.planes.push(plane(32, FIRST, false));
        let changes = showing.changes(&showing.screens_that_stay(|_, _| true));
        assert!(changes.contains(&(Part::Plane(handle(32)), "FB_ID", 0)));
        assert!(!changes.iter().any(|(part, ..)| *part == Part::Plane(handle(30))));
    }

    #[test]
    fn two_screens_on_one_crtc_are_separated() {
        let mut showing = laptop();
        showing.connectors[1].1 = handle(FIRST);
        let stay = showing.screens_that_stay(|_, _| true);
        assert_eq!(stay, HashMap::from([(handle(FIRST), handle(PANEL))]));
        assert!(showing.changes(&stay).contains(&(Part::Connector(handle(MONITOR)), "CRTC_ID", 0)));
    }

    #[test]
    fn a_screen_that_sleeps_gets_a_fresh_start() {
        let mut showing = laptop();
        showing.crtcs[0].1 = false;
        let stay = showing.screens_that_stay(|_, _| true);
        assert!(!stay.contains_key(&handle(FIRST)));
        let changes = showing.changes(&stay);
        assert!(changes.contains(&(Part::Crtc(handle(FIRST)), "MODE_ID", 0)));
        assert!(changes.contains(&(Part::Connector(handle(PANEL)), "CRTC_ID", 0)));
    }
}
