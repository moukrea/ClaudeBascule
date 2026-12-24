//! Claude in Chrome's pages through the macOS Accessibility API, like VoiceOver. Claude Bascule
//! needs the Accessibility permission (System Settings → Privacy & Security → Accessibility),
//! which only the user grants. Chrome builds its pages' accessibility tree once an assistive app
//! sets `AXManualAccessibility` on it, or `AXEnhancedUserInterface` (VoiceOver's) when it does
//! not take the first (no launcher flag); it is set back when the move ends, unless it was
//! already on.

use super::flow::{Control, Desktop, Kind, Page};
use super::Browser;
use core_foundation::array::{
    CFArray, CFArrayGetCount, CFArrayGetTypeID, CFArrayGetValueAtIndex, CFArrayRef,
};
use core_foundation::base::{CFGetTypeID, CFRelease, CFRetain, CFType, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringGetTypeID, CFStringRef};
use core_foundation::url::{CFURLGetString, CFURLGetTypeID, CFURLRef};
use std::ffi::c_void;

type AXUIElementRef = *const c_void;
type AXError = i32;
const AX_OK: AXError = 0;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
    static kAXTrustedCheckOptionPrompt: CFStringRef;
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> AXError;
    fn AXUIElementCopyMultipleAttributeValues(
        element: AXUIElementRef,
        attributes: *const c_void,
        options: u32,
        values: *mut *const c_void,
    ) -> AXError;
    fn AXUIElementSetAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: CFTypeRef,
    ) -> AXError;
    fn AXUIElementPerformAction(element: AXUIElementRef, action: CFStringRef) -> AXError;
    fn AXUIElementSetMessagingTimeout(element: AXUIElementRef, seconds: f32) -> AXError;
    fn AXUIElementCreateSystemWide() -> AXUIElementRef;
    fn AXUIElementGetPid(element: AXUIElementRef, pid: *mut i32) -> AXError;
    fn CGWindowListCopyWindowInfo(which: u32, relative_to: u32) -> CFArrayRef;
}

/// Whether Claude Bascule may use the accessibility (the user allowed it).
pub(crate) fn trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

/// Ask macOS to show its prompt for the Accessibility permission (the user decides there).
pub(crate) fn ask() -> bool {
    unsafe {
        let key = CFString::wrap_under_get_rule(kAXTrustedCheckOptionPrompt);
        let opts = CFDictionary::from_CFType_pairs(&[(key, CFBoolean::true_value())]);
        AXIsProcessTrustedWithOptions(opts.as_concrete_TypeRef() as *const c_void)
    }
}

/// Main programs of Chromium-based browsers (`<name>.app/Contents/MacOS/<name>`).
const PROGRAMS: &[&str] = &[
    "Google Chrome",
    "Google Chrome Beta",
    "Google Chrome Dev",
    "Google Chrome Canary",
    "Chromium",
    "Brave Browser",
    "Microsoft Edge",
    "Vivaldi",
];

/// An accessibility element, owned (released on drop).
pub(crate) struct El(AXUIElementRef);

impl Clone for El {
    fn clone(&self) -> Self {
        unsafe { CFRetain(self.0) };
        El(self.0)
    }
}

impl Drop for El {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) };
    }
}

fn cfstr(s: &str) -> CFString {
    CFString::new(s)
}

/// A CF value as a string (strings and URLs), else empty.
fn string(v: CFTypeRef) -> String {
    unsafe {
        if v.is_null() {
            return String::new();
        }
        let t = CFGetTypeID(v);
        if t == CFStringGetTypeID() {
            CFString::wrap_under_get_rule(v as CFStringRef).to_string()
        } else if t == CFURLGetTypeID() {
            let s = CFURLGetString(v as CFURLRef);
            if s.is_null() {
                String::new()
            } else {
                CFString::wrap_under_get_rule(s).to_string()
            }
        } else {
            String::new()
        }
    }
}

/// The elements of a CF array of elements.
fn elements(v: CFTypeRef) -> Vec<El> {
    unsafe {
        if v.is_null() || CFGetTypeID(v) != CFArrayGetTypeID() {
            return vec![];
        }
        let n = CFArrayGetCount(v as _);
        (0..n)
            .map(|i| {
                let e = CFArrayGetValueAtIndex(v as _, i);
                CFRetain(e);
                El(e)
            })
            .collect()
    }
}

fn copy(el: &El, attr: &str) -> Option<CFType> {
    unsafe {
        let mut v: CFTypeRef = std::ptr::null();
        (AXUIElementCopyAttributeValue(el.0, cfstr(attr).as_concrete_TypeRef(), &mut v) == AX_OK
            && !v.is_null())
        .then(|| CFType::wrap_under_create_rule(v))
    }
}

/// Several attributes in one round trip; a missing one comes back as an error value (ignored by
/// `string` and `elements`).
fn many(el: &El, names: &CFArray<CFString>) -> Vec<Option<CFType>> {
    unsafe {
        let mut out: *const c_void = std::ptr::null();
        if AXUIElementCopyMultipleAttributeValues(
            el.0,
            names.as_concrete_TypeRef() as *const c_void,
            0,
            &mut out,
        ) != AX_OK
            || out.is_null()
        {
            return vec![None; names.len() as usize];
        }
        let arr: CFArray<*const c_void> = CFArray::wrap_under_create_rule(out as _);
        (0..arr.len())
            .map(|i| {
                arr.get(i)
                    .map(|v| CFType::wrap_under_get_rule(*v as CFTypeRef))
            })
            .collect()
    }
}

fn raw(v: &Option<CFType>) -> CFTypeRef {
    v.as_ref().map_or(std::ptr::null(), |v| v.as_CFTypeRef())
}

/// Attributes that make Chromium build its pages' tree, in the order they are tried.
const SWITCHES: &[&str] = &["AXManualAccessibility", "AXEnhancedUserInterface"];

/// Browser parts that hold no page (not walked into).
const LEAVES: &[&str] = &[
    "AXButton",
    "AXCheckBox",
    "AXImage",
    "AXMenuButton",
    "AXPopUpButton",
    "AXRadioButton",
    "AXStaticText",
    "AXTextField",
    "AXTextArea",
    "AXToolbar",
    "AXMenuBar",
    "AXSlider",
    "AXLink",
];

pub(crate) struct Ax {
    pids: Vec<i32>,
    /// Browsers whose accessibility a move turned on (and the attribute), turned off again at
    /// the end.
    turned_on: Vec<(El, &'static str)>,
    /// Browsers that did not answer yet (just started), asked again at the next walk.
    pending: Vec<i32>,
    attrs: CFArray<CFString>,
    debug: bool,
}

/// The browser is busy (just started) and did not take the request.
const AX_CANNOT_COMPLETE: AXError = -25204;

/// A program, by its number.
fn application(pid: i32) -> El {
    unsafe {
        let app = El(AXUIElementCreateApplication(pid));
        AXUIElementSetMessagingTimeout(app.0, 3.0);
        app
    }
}

/// The program in front of the others, by its number: the one that has the keyboard. The system does not always say
/// which (`AXFocusedApplication` has no value once a window has closed): else the one whose window is in front, when it
/// says so itself, since one without a window can be there.
pub(crate) fn front() -> Option<i32> {
    let system = El(unsafe { AXUIElementCreateSystemWide() });
    let app = copy(&system, "AXFocusedApplication");
    let mut pid = 0;
    let of = |app: CFType| unsafe { AXUIElementGetPid(app.as_CFTypeRef(), &mut pid) } == AX_OK;
    if app.is_some_and(of) {
        return Some(pid);
    }
    // Those on the screen, from the front to the back, without the desktop's own.
    const SHOWN: u32 = 1 | 1 << 4;
    let all: CFArray<CFDictionary<CFString, CFType>> = unsafe {
        let all = CGWindowListCopyWindowInfo(SHOWN, 0);
        (!all.is_null()).then(|| CFArray::wrap_under_create_rule(all))?
    };
    let number = |w: &CFDictionary<CFString, CFType>, key: &'static str| {
        let v = w.find(CFString::from_static_string(key))?;
        v.downcast::<CFNumber>()?.to_i32()
    };
    let first = all
        .iter()
        .find(|w| number(w, "kCGWindowLayer") == Some(0))?;
    let pid = number(&first, "kCGWindowOwnerPID")?;
    let says = copy(&application(pid), "AXFrontmost")?.downcast::<CFBoolean>()?;
    bool::from(says).then_some(pid)
}

/// Put `was` in front again, when a browser is there instead: closing its window, a move leaves it there, and the
/// person out of the program they were in, and of its full screen.
pub(crate) fn back_to(was: i32) {
    let browser = |pid: i32| {
        let its = |folder: &std::path::Path| {
            let name = |n: &&str| folder.ends_with(format!("{n}.app/Contents/MacOS"));
            PROGRAMS.iter().any(name)
        };
        program(pid).is_some_and(|p| p.parent().is_some_and(its))
    };
    if !front().is_some_and(|now| now != was && browser(now)) {
        return;
    }
    let (app, front) = (application(was), cfstr("AXFrontmost"));
    let yes = CFBoolean::true_value();
    unsafe {
        AXUIElementSetAttributeValue(app.0, front.as_concrete_TypeRef(), yes.as_CFTypeRef());
    }
}

/// The program a process runs.
pub(crate) fn program(pid: i32) -> Option<std::path::PathBuf> {
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let len = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr() as *mut c_void, buf.len() as u32) };
    let path = String::from_utf8_lossy(&buf[..len.max(0) as usize]).into_owned();
    (len > 0).then(|| path.into())
}

/// Running processes of the browser a move works in.
fn processes(browser: &Browser) -> Vec<i32> {
    if !browser.pids.is_empty() {
        return browser.pids.iter().map(|p| *p as i32).collect();
    }
    let mut pids = vec![0i32; 8192];
    let n = unsafe {
        libc::proc_listallpids(
            pids.as_mut_ptr() as *mut c_void,
            (pids.len() * std::mem::size_of::<i32>()) as i32,
        )
    };
    pids.truncate(n.max(0) as usize);
    let its = |path: std::path::PathBuf| match &browser.exe {
        Some(exe) => path == *exe,
        None => PROGRAMS
            .iter()
            .any(|p| path.ends_with(format!("{p}.app/Contents/MacOS/{p}"))),
    };
    pids.into_iter()
        .filter(|pid| program(*pid).is_some_and(its))
        .collect()
}

impl Ax {
    pub(crate) fn new(browser: &Browser) -> Ax {
        let attrs = CFArray::from_CFTypes(&[
            cfstr("AXRole"),
            cfstr("AXTitle"),
            cfstr("AXDescription"),
            cfstr("AXValue"),
            cfstr("AXChildren"),
        ]);
        let pids = processes(browser);
        let mut ax = Ax {
            pending: pids.clone(),
            pids,
            turned_on: vec![],
            attrs,
            debug: std::env::var_os("BASCULE_A11Y_DEBUG").is_some(),
        };
        ax.switch_on();
        ax
    }

    /// Ask each browser to build its pages' tree. Chrome reacts to `AXEnhancedUserInterface`
    /// though AppKit then answers that the attribute is not implemented; only a browser that
    /// does not answer at all (just started) is asked again.
    fn switch_on(&mut self) {
        for pid in std::mem::take(&mut self.pending) {
            let app = El(unsafe { AXUIElementCreateApplication(pid) });
            unsafe { AXUIElementSetMessagingTimeout(app.0, 3.0) };
            for attr in SWITCHES {
                let was_on = copy(&app, attr)
                    .and_then(|v| v.downcast::<CFBoolean>())
                    .is_some_and(bool::from);
                if was_on {
                    break;
                }
                let set = unsafe {
                    AXUIElementSetAttributeValue(
                        app.0,
                        cfstr(attr).as_concrete_TypeRef(),
                        CFBoolean::true_value().as_CFTypeRef(),
                    )
                };
                if self.debug {
                    eprintln!("a11y: {attr} on {pid}: {set}");
                }
                if set == AX_CANNOT_COMPLETE {
                    self.pending.push(pid);
                    break;
                }
                if set == AX_OK || *attr == "AXEnhancedUserInterface" {
                    self.turned_on.push((app.clone(), attr));
                }
                if set == AX_OK {
                    break;
                }
            }
        }
    }

    fn apps(&self) -> Vec<El> {
        self.pids
            .iter()
            .map(|pid| {
                let app = El(unsafe { AXUIElementCreateApplication(*pid) });
                unsafe { AXUIElementSetMessagingTimeout(app.0, 3.0) };
                app
            })
            .collect()
    }
}

impl Drop for Ax {
    fn drop(&mut self) {
        for (app, attr) in &self.turned_on {
            unsafe {
                AXUIElementSetAttributeValue(
                    app.0,
                    cfstr(attr).as_concrete_TypeRef(),
                    CFBoolean::false_value().as_CFTypeRef(),
                )
            };
        }
    }
}

impl Desktop for Ax {
    type Node = El;

    fn browsers(&mut self) -> bool {
        self.switch_on();
        self.apps()
            .iter()
            .any(|a| copy(a, "AXWindows").is_some_and(|w| !elements(w.as_CFTypeRef()).is_empty()))
    }

    fn documents(&mut self) -> Vec<(El, String)> {
        self.switch_on();
        let mut docs = vec![];
        let mut seen = std::collections::BTreeMap::<String, usize>::new();
        for app in self.apps() {
            let Some(windows) = copy(&app, "AXWindows") else {
                continue;
            };
            let mut level = elements(windows.as_CFTypeRef());
            let mut budget = 4000usize;
            while !level.is_empty() && budget > 0 {
                budget = budget.saturating_sub(level.len());
                let mut next = vec![];
                for el in level {
                    let Some(role) = copy(&el, "AXRole").map(|r| string(r.as_CFTypeRef())) else {
                        continue;
                    };
                    if self.debug {
                        *seen.entry(role.clone()).or_default() += 1;
                    }
                    if role == "AXWebArea" {
                        let url = copy(&el, "AXURL")
                            .map(|u| string(u.as_CFTypeRef()))
                            .unwrap_or_default();
                        if self.debug {
                            eprintln!("a11y: page {url:?}");
                        }
                        docs.push((el, url));
                        continue;
                    }
                    if LEAVES.contains(&role.as_str()) {
                        continue;
                    }
                    if let Some(kids) = copy(&el, "AXChildren") {
                        next.extend(elements(kids.as_CFTypeRef()));
                    }
                }
                level = next;
            }
        }
        if self.debug && docs.is_empty() {
            eprintln!("a11y: no page; walked {seen:?}");
        }
        docs
    }

    fn page(&mut self, doc: &El) -> Page<El> {
        let mut page = Page::default();
        // Depth first, in document order.
        let mut stack = vec![doc.clone()];
        let mut budget = 5000usize;
        while let Some(el) = stack.pop() {
            if budget == 0 {
                break;
            }
            budget -= 1;
            let v = many(&el, &self.attrs);
            let get = |i: usize| v.get(i).map(raw).unwrap_or(std::ptr::null());
            let role = string(get(0));
            let title = string(get(1));
            let desc = string(get(2));
            let value = string(get(3));
            for s in [&title, &desc, &value] {
                if !s.is_empty() {
                    page.text.push_str(&s.to_lowercase());
                    page.text.push(' ');
                }
            }
            let name = if title.trim().is_empty() {
                desc.clone()
            } else {
                title.clone()
            };
            if self.debug && !name.is_empty() {
                eprintln!("a11y:   {role} {name:?}");
            }
            let kind = match role.as_str() {
                "AXButton" => Some(Kind::Button),
                "AXPopUpButton" | "AXMenuButton" => Some(Kind::MenuButton),
                "AXMenuItem" => Some(Kind::MenuItem),
                _ => None,
            };
            if let Some(kind) = kind {
                page.controls.push(Control {
                    node: el.clone(),
                    kind,
                    name,
                });
            }
            let mut kids = elements(get(4));
            kids.reverse();
            stack.extend(kids);
        }
        page
    }

    fn press(&mut self, node: &El) -> bool {
        unsafe { AXUIElementPerformAction(node.0, cfstr("AXPress").as_concrete_TypeRef()) == AX_OK }
    }
}
