use super::{Browser, picker::call};
use anyhow::Result;
use gpui::{prelude::*, *};
use gpui_kit::component::{
    Sizable,
    button::{Button, ButtonVariants},
    menu::{DropdownMenu, PopupMenuItem},
};
use serde_json::json;
use std::{cell::{Cell, RefCell}, rc::Rc};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;

#[derive(Clone, Copy)]
struct Profile {
    width: u32,
    height: u32,
    dpr: u8,
    touch: bool,
    platform: &'static str,
    ua: &'static str,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Device {
    #[default]
    Desktop,
    IPhone,
    IPad,
    MacBook,
}

impl Device {
    fn label(self) -> &'static str {
        match self {
            Self::Desktop => "Desktop",
            Self::IPhone => "iPhone 17 Pro Max",
            Self::IPad => "iPad Air 11″ (M2)",
            Self::MacBook => "MacBook Pro 14″ (M4)",
        }
    }

    // CSS pixels, not the number of physical pixels on the Retina display.
    fn profile(self) -> Option<Profile> {
        Some(match self {
            Self::Desktop => return None,
            Self::IPhone => Profile {
                width: 440, height: 956, dpr: 3, touch: true, platform: "iPhone",
                ua: "Mozilla/5.0 (iPhone; CPU iPhone OS 18_6 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Mobile/15E148 Safari/604.1",
            },
            Self::IPad => Profile {
                width: 820, height: 1180, dpr: 2, touch: true, platform: "iPad",
                ua: "Mozilla/5.0 (iPad; CPU OS 18_6 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Mobile/15E148 Safari/604.1",
            },
            Self::MacBook => Profile {
                width: 1512, height: 982, dpr: 2, touch: false, platform: "MacIntel",
                ua: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15",
            },
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Layout {
    device: Device,
    scale: f32,
    touch_mouse: bool,
}

impl Layout {
    const NATIVE: Self = Self { device: Device::Desktop, scale: 1., touch_mouse: false };

    async fn apply(self, web: &ICoreWebView2, previous: Option<Self>) -> Result<()> {
        let profile = self.device.profile();
        let device_changed = previous.is_none_or(|layout| layout.device != self.device);
        if device_changed {
            let (ua, platform, touch) = profile.map_or(("", "", false), |p| (p.ua, p.platform, p.touch));
            call(web, "Emulation.setUserAgentOverride", json!({"userAgent":ua,"platform":platform})).await?;
            let points = if touch { json!({"enabled":true,"maxTouchPoints":5}) } else { json!({"enabled":false}) };
            call(web, "Emulation.setTouchEmulationEnabled", points).await?;
        }
        if previous.is_none_or(|layout| layout.touch_mouse != self.touch_mouse) {
            call(web, "Emulation.setEmitTouchEventsForMouse", json!({"enabled":self.touch_mouse,"configuration":"mobile"})).await?;
        }
        if device_changed || previous.is_none_or(|layout| layout.scale != self.scale) {
            if let Some(p) = profile {
                call(web, "Emulation.setDeviceMetricsOverride", json!({
                    "width":p.width,"height":p.height,"screenWidth":p.width,"screenHeight":p.height,
                    "deviceScaleFactor":p.dpr,"mobile":p.touch,"scale":self.scale,
                    "screenOrientation":{"type":if p.touch { "portraitPrimary" } else { "landscapePrimary" },"angle":if p.touch { 0 } else { 90 }},
                    "dontSetVisibleSize":true
                })).await?;
            } else {
                call(web, "Emulation.clearDeviceMetricsOverride", json!({})).await?;
            }
        }
        if device_changed {
            call(web, "Emulation.resetPageScaleFactor", json!({})).await?;
        }
        Ok(())
    }
}

pub(super) struct Preview {
    selected: Cell<Device>,
    pub(super) menu_open: Cell<bool>,
    requested: Cell<Option<Layout>>,
    task: RefCell<Option<Task<()>>>,
    failed: Cell<bool>,
}

impl Default for Preview {
    fn default() -> Self {
        Self {
            selected: Cell::default(), menu_open: Cell::default(),
            requested: Cell::new(Some(Layout::NATIVE)), task: RefCell::default(), failed: Cell::default(),
        }
    }
}

impl Preview {
    pub(super) fn error(&self) -> Option<&'static str> {
        self.failed.get().then_some("Não foi possível aplicar a prévia. Selecione o dispositivo novamente.")
    }

    pub(super) fn fit(&self, bounds: Bounds<Pixels>, inspecting: bool) -> (Bounds<Pixels>, Layout) {
        let device = self.selected.get();
        let Some(p) = device.profile() else { return (bounds, Layout::NATIVE) };
        let available = bounds.size;
        let scale = 1.0_f32.min(f32::from(available.width) / p.width as f32)
            .min(f32::from(available.height) / p.height as f32);
        let size = size(px(p.width as f32 * scale), px(p.height as f32 * scale));
        let origin = point(bounds.origin.x + (available.width - size.width) * 0.5,
                           bounds.origin.y + (available.height - size.height) * 0.5);
        (Bounds::new(origin, size), Layout { device, scale, touch_mouse: p.touch && !inspecting })
    }
}

impl Browser {
    pub(super) fn device_selector(self: &Rc<Self>) -> impl IntoElement + use<> {
        let current = self.preview.selected.get();
        let browser = Rc::downgrade(self);
        let for_open = browser.clone();
        Button::new("browser-device").small().ghost().label(current.label()).dropdown_caret(true)
            .accessibility_label(format!("Dispositivo: {}", current.label()))
            .tooltip("Simular dispositivo")
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, _| {
                let mut menu = menu.min_w(px(205.));
                for device in [Device::Desktop, Device::IPhone, Device::IPad, Device::MacBook] {
                    let browser = browser.clone();
                    menu = menu.item(PopupMenuItem::new(device.label()).checked(current == device)
                        .on_click(move |_, window, _| {
                            if let Some(browser) = browser.upgrade() {
                                browser.preview.selected.set(device);
                                if browser.preview.failed.get() { browser.preview.requested.set(None); }
                                window.refresh();
                            }
                        }));
                }
                menu
            }).on_open_change(move |open, window, _| {
                if let Some(browser) = for_open.upgrade() {
                    browser.preview.menu_open.set(*open);
                    window.refresh();
                }
            })
    }

    // The native child bounds and CDP's visual scale are independent of layout CSS pixels.
    // Serialize protocol work; during a window drag only the most recent pending size matters.
    pub(super) fn sync_device(self: &Rc<Self>, layout: Layout, window: &Window, cx: &App) {
        let previous = self.preview.requested.replace(Some(layout));
        if previous == Some(layout) || self.preview.task.borrow().is_some() { return; }
        let Some(web) = self.web() else { self.preview.requested.set(previous); return };
        let browser = Rc::downgrade(self);
        let mut previous = previous.filter(|_| !self.preview.failed.get());
        let task = window.spawn(cx, async move |cx| {
            let mut target = layout;
            loop {
                let ok = target.apply(&web, previous).await.is_ok();
                let Some(browser) = browser.upgrade() else { break };
                if browser.preview.requested.get() == Some(target) {
                    browser.preview.task.take();
                    if browser.preview.failed.replace(!ok) != !ok {
                        let _ = cx.update(|window, _| window.refresh());
                    }
                    break;
                }
                previous = ok.then_some(target);
                let Some(next) = browser.preview.requested.get() else { browser.preview.task.take(); break };
                target = next;
            }
        });
        self.preview.task.replace(Some(task));
    }
}
