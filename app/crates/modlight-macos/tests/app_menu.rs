//! The app's own menu, beside the apple, against a real `NSApplication` (no window, no Dock
//! icon): in the language of the app. It was in English in the Polish app.

#[cfg(target_os = "macos")]
fn main() {
    use modlight_core::l10n::{Language, set_language};
    use objc2::runtime::Sel;
    use objc2::{MainThreadOnly, sel};
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSMenu, NSMenuItem};
    use objc2_foundation::{MainThreadMarker, NSString};

    let mtm = MainThreadMarker::new().expect("the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);

    // As winit makes it (`platform_impl/macos/menu.rs`).
    let menu = NSMenu::new(mtm);
    let add = |title: &str, action: Option<Sel>| {
        let (title, key) = (NSString::from_str(title), NSString::from_str(""));
        // SAFETY: the actions are messages every application answers.
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &title,
                action,
                &key,
            )
        };
        menu.addItem(&item);
        item
    };
    add("About Modlight", Some(sel!(orderFrontStandardAboutPanel:)));
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add("Services", None).setSubmenu(Some(&NSMenu::new(mtm)));
    add("Hide Modlight", Some(sel!(hide:)));
    add("Hide Others", Some(sel!(hideOtherApplications:)));
    add("Show All", Some(sel!(unhideAllApplications:)));
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add("Quit Modlight", Some(sel!(terminate:)));
    let bar = NSMenu::new(mtm);
    let first = NSMenuItem::new(mtm);
    first.setSubmenu(Some(&menu));
    bar.addItem(&first);
    app.setMainMenu(Some(&bar));

    let words = || -> Vec<String> {
        let titles = menu.itemArray().into_iter().map(|i| i.title().to_string());
        titles.filter(|title| !title.is_empty()).collect()
    };
    let english = words();
    set_language(Language::Polish);
    modlight_macos::menu::name_app_menu();
    assert_eq!(
        words(),
        [
            "Informacje o Modlight",
            "Usługi",
            "Ukryj Modlight",
            "Ukryj pozostałe",
            "Pokaż wszystkie",
            "Zakończ Modlight",
        ]
    );
    set_language(Language::English);
    modlight_macos::menu::name_app_menu();
    assert_eq!(words(), english);
    println!("the app's menu speaks the language of the app");
}

#[cfg(not(target_os = "macos"))]
fn main() {}
