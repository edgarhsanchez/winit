//! The scene-based life cycle.
//!
//! An app linked against the iOS 27 SDK must adopt `UIScene`, or UIKit refuses to launch it:
//! `UIApplicationMain` traps with "UIScene life cycle is required for apps built with this SDK".
//! An app adopts it by declaring `UIApplicationSceneManifest` in its `Info.plist`.
//!
//! Once it has, a `UIWindow` is shown only inside a `UIWindowScene`. A window made with
//! `initWithFrame:` belongs to no scene: it is never displayed and never laid out, so the view
//! reports no size and the application draws into nothing.
//!
//! Winit keeps its notification-based design here, so the application still owns both the
//! application delegate and the scene delegate. A window is created inside the connected window
//! scene when there is one. A window created before any scene has connected is moved into the
//! first window scene that does. An app without a scene manifest behaves exactly as before.

use std::cell::RefCell;

use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{msg_send, msg_send_id, ClassType};
use objc2_foundation::{CGRect, MainThreadMarker, NSArray, NSNotificationName, NSString};
use objc2_ui_kit::UIApplication;

use super::window::WinitUIWindow;

extern "C" {
    /// Posted with the `UIScene` as its object when UIKit adds a scene to the app (iOS 13+).
    pub(crate) static UISceneWillConnectNotification: &'static NSNotificationName;
}

/// `UISceneActivationStateForegroundActive` and `UISceneActivationStateForegroundInactive`.
const FOREGROUND: [isize; 2] = [0, 1];

/// A window created before any window scene connected, waiting to be moved into one.
struct Waiting {
    window: Weak<WinitUIWindow>,
    /// The application gave the window a size, so it keeps its own frame. Otherwise it fills
    /// the scene it joins, as a scene-less window fills the screen.
    sized: bool,
}

thread_local! {
    // Only the main thread touches UIKit windows.
    static WAITING: RefCell<Vec<Waiting>> = const { RefCell::new(Vec::new()) };
}

/// Whether the app declared `UIApplicationSceneManifest`, and so runs the scene life cycle.
pub(crate) fn uses_scenes(_mtm: MainThreadMarker) -> bool {
    let key = NSString::from_str("UIApplicationSceneManifest");
    let Some(bundle_class) = AnyClass::get("NSBundle") else { return false };
    let bundle: Option<Retained<AnyObject>> = unsafe { msg_send_id![bundle_class, mainBundle] };
    let Some(bundle) = bundle else { return false };
    let manifest: Option<Retained<AnyObject>> =
        unsafe { msg_send_id![&bundle, objectForInfoDictionaryKey: &*key] };
    manifest.is_some()
}

fn is_window_scene(scene: &AnyObject) -> bool {
    match AnyClass::get("UIWindowScene") {
        Some(class) => unsafe { msg_send![scene, isKindOfClass: class] },
        None => false,
    }
}

/// The window scene a new window should join: a foreground one if there is one, else any.
/// `None` before `UIApplicationMain` has run, and before the first scene connects.
pub(crate) fn connected_window_scene(_mtm: MainThreadMarker) -> Option<Retained<AnyObject>> {
    let app: Option<Retained<UIApplication>> =
        unsafe { msg_send_id![UIApplication::class(), sharedApplication] };
    let app = app?;
    let scenes: Retained<AnyObject> = unsafe { msg_send_id![&app, connectedScenes] };
    let scenes: Retained<NSArray<AnyObject>> = unsafe { msg_send_id![&scenes, allObjects] };
    let mut fallback = None;
    for i in 0..scenes.count() {
        let scene: Retained<AnyObject> = unsafe { msg_send_id![&scenes, objectAtIndex: i] };
        if !is_window_scene(&scene) {
            continue;
        }
        let state: isize = unsafe { msg_send![&scene, activationState] };
        if FOREGROUND.contains(&state) {
            return Some(scene);
        }
        fallback.get_or_insert(scene);
    }
    fallback
}

/// The bounds a window filling `scene` should have.
fn scene_bounds(scene: &AnyObject) -> CGRect {
    let space: Retained<AnyObject> = unsafe { msg_send_id![scene, coordinateSpace] };
    unsafe { msg_send![&space, bounds] }
}

/// Allocate a window. In a scene app it joins the connected window scene, or waits for the
/// first one to connect. `sized` says the application chose `frame` rather than the screen.
pub(crate) fn new_window(
    mtm: MainThreadMarker,
    frame: CGRect,
    sized: bool,
) -> Retained<WinitUIWindow> {
    if !uses_scenes(mtm) {
        return unsafe { msg_send_id![mtm.alloc::<WinitUIWindow>(), initWithFrame: frame] };
    }
    if let Some(scene) = connected_window_scene(mtm) {
        let window: Retained<WinitUIWindow> =
            unsafe { msg_send_id![mtm.alloc::<WinitUIWindow>(), initWithWindowScene: &*scene] };
        let frame = if sized { frame } else { scene_bounds(&scene) };
        window.setFrame(frame);
        return window;
    }
    let window: Retained<WinitUIWindow> =
        unsafe { msg_send_id![mtm.alloc::<WinitUIWindow>(), initWithFrame: frame] };
    WAITING.with(|waiting| {
        waiting.borrow_mut().push(Waiting { window: Weak::from_retained(&window), sized })
    });
    window
}

/// A scene connected: move every window still waiting for one into it, and show it again if
/// the application had shown it.
pub(crate) fn scene_will_connect(_mtm: MainThreadMarker, scene: &AnyObject) {
    if !is_window_scene(scene) {
        return;
    }
    let waiting = WAITING.with(|waiting| std::mem::take(&mut *waiting.borrow_mut()));
    for Waiting { window, sized } in waiting {
        let Some(window) = window.load() else { continue };
        let _: () = unsafe { msg_send![&window, setWindowScene: scene] };
        if !sized {
            window.setFrame(scene_bounds(scene));
        }
        if !window.isHidden() {
            window.makeKeyAndVisible();
        }
    }
}
