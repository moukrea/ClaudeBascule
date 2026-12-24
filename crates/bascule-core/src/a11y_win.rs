//! Claude in Chrome's pages through Windows UI Automation, like a screen reader. Chrome builds the
//! accessibility tree of its pages when a UI Automation client asks for it (no launcher flag).
//! Only the browser's own windows are walked, and only down to the pages they show: a page's
//! content is read in one call, and only for the pages a move needs.

use super::flow::{Control, Desktop, Kind, Page};
use super::Browser;
use std::collections::HashMap;
use windows::core::Interface;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_BSTR, VT_I4};
use windows::Win32::UI::Accessibility::*;

/// MSAA roles and state (`LegacyIAccessible`): a button that opens a menu, a menu item, and the
/// state of an element with a popup (Chromium sets them from `aria-haspopup` and `role`).
const ROLE_BUTTONMENU: i32 = 0x39;
const ROLE_MENUITEM: i32 = 0x0c;
const STATE_HASPOPUP: i32 = 0x4000_0000;

/// Programs of Chromium-based browsers (Chrome and Chromium share theirs).
const PROGRAMS: &[&str] = &["chrome.exe", "msedge.exe", "brave.exe", "vivaldi.exe"];

/// Browser parts that hold no page (not walked into): the tab strip with its many tabs, the
/// toolbar, and plain controls.
fn leaf(t: UIA_CONTROLTYPE_ID) -> bool {
    [
        UIA_ButtonControlTypeId,
        UIA_CheckBoxControlTypeId,
        UIA_ComboBoxControlTypeId,
        UIA_EditControlTypeId,
        UIA_HyperlinkControlTypeId,
        UIA_ImageControlTypeId,
        UIA_ListControlTypeId,
        UIA_MenuBarControlTypeId,
        UIA_MenuItemControlTypeId,
        UIA_RadioButtonControlTypeId,
        UIA_ScrollBarControlTypeId,
        UIA_SeparatorControlTypeId,
        UIA_SliderControlTypeId,
        UIA_StatusBarControlTypeId,
        UIA_TabControlTypeId,
        UIA_TabItemControlTypeId,
        UIA_TextControlTypeId,
        UIA_TitleBarControlTypeId,
        UIA_ToolBarControlTypeId,
        UIA_ToolTipControlTypeId,
    ]
    .contains(&t)
}

/// COM for this thread, released last.
struct Com(bool);

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

pub(crate) struct Uia {
    a: IUIAutomation,
    all: IUIAutomationCondition,
    cache: IUIAutomationCacheRequest,
    pids: Vec<u32>,
    exe: Option<String>,
    programs: HashMap<u32, bool>,
    debug: bool,
    // Dropped last: COM goes once every interface above is released.
    _com: Com,
}

fn text(v: &VARIANT) -> String {
    unsafe {
        let inner = &v.Anonymous.Anonymous;
        if inner.vt == VT_BSTR {
            inner.Anonymous.bstrVal.to_string()
        } else {
            String::new()
        }
    }
}

fn number(v: &VARIANT) -> i32 {
    unsafe {
        let inner = &v.Anonymous.Anonymous;
        if inner.vt == VT_I4 {
            inner.Anonymous.lVal
        } else {
            0
        }
    }
}

fn flag(v: &VARIANT) -> bool {
    unsafe {
        let inner = &v.Anonymous.Anonymous;
        inner.vt == VT_BOOL && inner.Anonymous.boolVal.0 != 0
    }
}

fn program(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            h,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(h);
        ok.ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// Whether the process `pid` has a window on the screen.
pub(crate) fn has_a_window(pid: u32) -> bool {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::*;
    struct Look {
        pid: u32,
        found: bool,
    }
    unsafe extern "system" fn each(window: HWND, look: LPARAM) -> BOOL {
        let look = &mut *(look.0 as *mut Look);
        let mut of = 0;
        GetWindowThreadProcessId(window, Some(&mut of));
        look.found |= of == look.pid && IsWindowVisible(window).as_bool();
        (!look.found).into()
    }
    let mut look = Look { pid, found: false };
    // SAFETY: `each` runs during this call only. Stopped before the last window, it answers an error.
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut look as *mut Look as isize)) };
    look.found
}

impl Uia {
    pub(crate) fn new(browser: &Browser) -> anyhow::Result<Uia> {
        unsafe {
            let com = Com(CoInitializeEx(None, COINIT_MULTITHREADED).is_ok());
            let a: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
                .or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER))?;
            // A browser that stops answering must not hold a move for long.
            if let Ok(a2) = a.cast::<IUIAutomation2>() {
                let _ = a2.SetConnectionTimeout(3000);
                let _ = a2.SetTransactionTimeout(5000);
            }
            let all = a.CreateTrueCondition()?;
            let cache = a.CreateCacheRequest()?;
            for p in [
                UIA_ControlTypePropertyId,
                UIA_NamePropertyId,
                UIA_ClassNamePropertyId,
                UIA_ProcessIdPropertyId,
                UIA_ValueValuePropertyId,
                UIA_IsExpandCollapsePatternAvailablePropertyId,
                UIA_ExpandCollapseExpandCollapseStatePropertyId,
                UIA_LegacyIAccessibleRolePropertyId,
                UIA_LegacyIAccessibleStatePropertyId,
            ] {
                cache.AddProperty(p)?;
            }
            Ok(Uia {
                a,
                all,
                cache,
                pids: browser.pids.clone(),
                exe: browser
                    .exe
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_lowercase()),
                programs: HashMap::new(),
                debug: std::env::var_os("BASCULE_A11Y_DEBUG").is_some(),
                _com: com,
            })
        }
    }

    fn found(&self, a: Option<IUIAutomationElementArray>) -> Vec<IUIAutomationElement> {
        let Some(a) = a else { return vec![] };
        let n = unsafe { a.Length() }.unwrap_or(0);
        (0..n)
            .filter_map(|i| unsafe { a.GetElement(i) }.ok())
            .collect()
    }

    fn children(&self, el: &IUIAutomationElement) -> Vec<IUIAutomationElement> {
        self.found(unsafe { el.FindAllBuildCache(TreeScope_Children, &self.all, &self.cache) }.ok())
    }

    fn kind(el: &IUIAutomationElement) -> UIA_CONTROLTYPE_ID {
        unsafe { el.CachedControlType() }.unwrap_or_default()
    }

    fn name(el: &IUIAutomationElement) -> String {
        unsafe { el.CachedName() }
            .map(|b| b.to_string())
            .unwrap_or_default()
    }

    fn class(el: &IUIAutomationElement) -> String {
        unsafe { el.CachedClassName() }
            .map(|b| b.to_string())
            .unwrap_or_default()
    }

    fn value(el: &IUIAutomationElement) -> String {
        unsafe { el.GetCachedPropertyValue(UIA_ValueValuePropertyId) }
            .map(|v| text(&v))
            .unwrap_or_default()
    }

    fn int(el: &IUIAutomationElement, p: UIA_PROPERTY_ID) -> i32 {
        unsafe { el.GetCachedPropertyValue(p) }
            .map(|v| number(&v))
            .unwrap_or(0)
    }

    fn expands(el: &IUIAutomationElement) -> bool {
        unsafe { el.GetCachedPropertyValue(UIA_IsExpandCollapsePatternAvailablePropertyId) }
            .map(|v| flag(&v))
            .unwrap_or(false)
    }

    /// Whether a process is the browser a move works in.
    fn in_scope(&mut self, pid: u32) -> bool {
        if !self.pids.is_empty() {
            return self.pids.contains(&pid);
        }
        let exe = self.exe.clone();
        *self.programs.entry(pid).or_insert_with(|| {
            let Some(path) = program(pid).map(|p| p.to_lowercase()) else {
                return false;
            };
            match exe {
                Some(e) => path == e,
                None => PROGRAMS.iter().any(|p| path.ends_with(&format!("\\{p}"))),
            }
        })
    }

    /// The browser's top-level windows.
    fn windows(&mut self) -> Vec<IUIAutomationElement> {
        let Ok(root) = (unsafe { self.a.GetRootElementBuildCache(&self.cache) }) else {
            return vec![];
        };
        let mut out = vec![];
        for w in self.children(&root) {
            if Self::class(&w) != "Chrome_WidgetWin_1" {
                continue;
            }
            let pid = unsafe { w.CachedProcessId() }.unwrap_or(0) as u32;
            if self.in_scope(pid) {
                out.push(w);
            }
        }
        out
    }
}

impl Desktop for Uia {
    type Node = IUIAutomationElement;

    fn browsers(&mut self) -> bool {
        !self.windows().is_empty()
    }

    fn documents(&mut self) -> Vec<(IUIAutomationElement, String)> {
        let mut docs = vec![];
        for w in self.windows() {
            // Breadth first, one call per element walked into.
            let mut level = self.children(&w);
            let mut budget = 4000usize;
            while !level.is_empty() && budget > 0 {
                budget = budget.saturating_sub(level.len());
                let mut next = vec![];
                for el in level {
                    let t = Self::kind(&el);
                    // A page's document has no class name; the browser's own views that host
                    // pages are documents too (WebView, ContentsWebView), and are walked into.
                    if t == UIA_DocumentControlTypeId && Self::class(&el).is_empty() {
                        let url = Self::value(&el);
                        if self.debug {
                            eprintln!("a11y: page {url:?}");
                        }
                        docs.push((el, url));
                        continue;
                    }
                    if leaf(t) {
                        continue;
                    }
                    next.extend(self.children(&el));
                }
                level = next;
            }
        }
        docs
    }

    fn page(&mut self, doc: &IUIAutomationElement) -> Page<IUIAutomationElement> {
        let all = self.found(
            unsafe { doc.FindAllBuildCache(TreeScope_Descendants, &self.all, &self.cache) }.ok(),
        );
        let mut page = Page::default();
        for el in all {
            let t = Self::kind(&el);
            let name = Self::name(&el);
            let value = Self::value(&el);
            if self.debug && !name.is_empty() {
                eprintln!("a11y:   {} {name:?}", t.0);
            }
            page.text.push_str(&name.to_lowercase());
            page.text.push(' ');
            page.text.push_str(&value.to_lowercase());
            page.text.push(' ');
            // A button that opens a menu shows as a button with the ExpandCollapse pattern, or,
            // through MSAA, with the menu button role or the popup state.
            let role = Self::int(&el, UIA_LegacyIAccessibleRolePropertyId);
            let state = Self::int(&el, UIA_LegacyIAccessibleStatePropertyId);
            let popup =
                Self::expands(&el) || role == ROLE_BUTTONMENU || state & STATE_HASPOPUP != 0;
            let kind = if role == ROLE_BUTTONMENU {
                Kind::MenuButton
            } else if t == UIA_MenuItemControlTypeId || role == ROLE_MENUITEM {
                Kind::MenuItem
            } else if t == UIA_ButtonControlTypeId {
                if popup {
                    Kind::MenuButton
                } else {
                    Kind::Button
                }
            } else {
                continue;
            };
            if self.debug {
                let open = Self::int(&el, UIA_ExpandCollapseExpandCollapseStatePropertyId);
                eprintln!(
                    "a11y:   -> {kind:?} (role {role:#x}, state {state:#x}, expanded {open})"
                );
            }
            page.controls.push(Control {
                node: el,
                kind,
                name,
            });
        }
        page
    }

    fn press(&mut self, node: &IUIAutomationElement) -> bool {
        // No focus is moved: the user's window stays where it is.
        let menu = unsafe {
            node.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
                UIA_ExpandCollapsePatternId,
            )
        }
        .ok();
        let Some(menu) = menu else {
            // A plain button: Invoke, or its default action (a click) when it has no Invoke.
            let done = unsafe {
                match node.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
                    Ok(p) => p.Invoke(),
                    Err(_) => node
                        .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(
                            UIA_LegacyIAccessiblePatternId,
                        )
                        .and_then(|p| p.DoDefaultAction()),
                }
            };
            if self.debug {
                eprintln!("a11y: press {:?}: {done:?}", Self::name(node));
            }
            return done.is_ok();
        };
        // A button that opens a menu: Chrome clicks it on Expand (its default action does
        // nothing there); the other ways in turn, until the button says its menu is open.
        let ways: [(&str, &dyn Fn() -> windows::core::Result<()>); 3] = [
            ("expand", &|| unsafe { menu.Expand() }),
            ("default action", &|| unsafe {
                node.GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(
                    UIA_LegacyIAccessiblePatternId,
                )
                .and_then(|p| p.DoDefaultAction())
            }),
            ("invoke", &|| unsafe {
                node.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .and_then(|p| p.Invoke())
            }),
        ];
        let open = || {
            unsafe { menu.CurrentExpandCollapseState() }
                .is_ok_and(|s| s == ExpandCollapseState_Expanded)
        };
        for (how, way) in ways {
            let done = way();
            if self.debug {
                eprintln!("a11y: press {:?} by {how}: {done:?}", Self::name(node));
            }
            if done.is_err() {
                continue;
            }
            for _ in 0..10 {
                if open() {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
        }
        false
    }
}
