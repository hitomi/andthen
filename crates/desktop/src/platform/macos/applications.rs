//! Query Launch Services only for items shown in the application picker.
use objc2::{AnyThread, MainThreadMarker, rc::autoreleasepool};
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSModalResponseOK, NSOpenPanel, NSWorkspace,
};
use objc2_foundation::{
    NSArray, NSBundle, NSDictionary, NSFileManager, NSPoint, NSRect, NSSize, NSString, NSURL,
    ns_string,
};
use objc2_uniform_type_identifiers::UTTypeApplicationBundle;

pub(crate) fn application_info(id: &str) -> Option<(String, Option<Vec<u8>>)> {
    autoreleasepool(|_| {
        let workspace = NSWorkspace::sharedWorkspace();
        let path = workspace
            .URLForApplicationWithBundleIdentifier(&NSString::from_str(id))?
            .path()?;
        let name = NSFileManager::defaultManager()
            .displayNameAtPath(&path)
            .to_string();
        let icon = workspace.iconForFile(&path);
        let mut rect = NSRect::new(NSPoint::new(0., 0.), NSSize::new(36., 36.));
        // SAFETY: AppKit borrows the writable rect for this call only.
        // No custom context, hints or encoder properties are supplied.
        let png = unsafe {
            icon.CGImageForProposedRect_context_hints(&mut rect, None, None)
                .and_then(|cg| {
                    NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &cg)
                        .representationUsingType_properties(
                            NSBitmapImageFileType::PNG,
                            &NSDictionary::new(),
                        )
                        .map(|bytes| bytes.to_vec())
                })
        };
        Some((name, png))
    })
}

pub(super) fn choose() -> Option<Vec<Option<String>>> {
    let panel = NSOpenPanel::openPanel(MainThreadMarker::new()?);
    // SAFETY: immutable type exported by UniformTypeIdentifiers.
    panel.setAllowedContentTypes(&NSArray::from_slice(&[unsafe { UTTypeApplicationBundle }]));
    panel.setDirectoryURL(Some(&NSURL::fileURLWithPath(ns_string!("/Applications"))));
    panel.setAllowsMultipleSelection(true);
    panel.setPrompt(Some(&NSString::from_str(crate::library::label(
        "添加", "Add",
    ))));
    if panel.runModal() != NSModalResponseOK {
        return None;
    }
    Some(
        panel
            .URLs()
            .iter()
            .map(|url| {
                NSBundle::bundleWithURL(&url)?
                    .bundleIdentifier()
                    .map(|s| s.to_string())
            })
            .collect(),
    )
}

pub(super) fn notifications(enable: bool, cx: &mut gpui::App) {
    use andthen_application::workspace::DesktopWorkspace;
    use objc2_user_notifications::{UNAuthorizationOptions, UNUserNotificationCenter};
    let Some(app) = DesktopWorkspace::application() else {
        return;
    };
    let Some(profile) = app.preferences.get() else {
        return;
    };
    let bundled = NSBundle::mainBundle().bundleIdentifier().is_some();
    let Some(request) = profile.notifications(enable, bundled, crate::english()) else {
        return;
    };
    let owner = std::rc::Rc::downgrade(&app);
    let (tx, rx) = async_channel::bounded(1);
    let block = block2::RcBlock::new(
        move |granted: objc2::runtime::Bool, error: *mut objc2_foundation::NSError| {
            let _ = tx.try_send(error.is_null().then_some(granted.as_bool()));
        },
    );
    UNUserNotificationCenter::currentNotificationCenter()
        .requestAuthorizationWithOptions_completionHandler(UNAuthorizationOptions::Alert, &block);
    cx.spawn(async move |_| {
        let granted = rx.recv().await.ok().flatten();
        if DesktopWorkspace::application()
            .is_some_and(|app| owner.ptr_eq(&std::rc::Rc::downgrade(&app)))
        {
            request.finish(granted);
        }
    })
    .detach();
}

/// System notifications contain no source text, answer, file name or path.
pub(super) fn notify(body: &str) {
    use objc2_app_kit::NSApplication;
    use objc2_user_notifications::{
        UNMutableNotificationContent, UNNotificationRequest, UNUserNotificationCenter,
    };
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    if NSApplication::sharedApplication(mtm).isActive()
        || NSBundle::mainBundle().bundleIdentifier().is_none()
    {
        return;
    }
    let content = UNMutableNotificationContent::new();
    content.setTitle(ns_string!("AndThen"));
    content.setBody(&NSString::from_str(body));
    let id = NSString::from_str(&uuid::Uuid::new_v4().to_string());
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(&id, &content, None);
    UNUserNotificationCenter::currentNotificationCenter()
        .addNotificationRequest_withCompletionHandler(&request, None);
}
