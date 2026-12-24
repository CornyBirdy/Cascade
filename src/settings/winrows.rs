//! The rows for the rest of Windows' own settings (see `winset::extra`,
//! `winset::touchpad`, `winset::update` and `gestures`): one old page's
//! worth (section 8, which had none), placed on the pages of the tree
//! beside the settings Windows' Settings shows them with.

use super::{row, slider, Ctl, Row, Unit};

pub(super) fn rows() -> Vec<Row> {
    use Ctl::*;
    vec![
        // System > Display.
        row("win_brightness", "Brightness", "The built-in screen's, and screens that take it over their cable (DDC/CI).", slider(0.0, 100.0, 1.0, Unit::Count)),
        row("win_video_enhance", "Enhance video automatically", "Windows touches up videos as they play, where the graphics card can.", Toggle),
        // System > Notifications.
        row("win_app_notifs", "Notifications from each app", "Turn one app's notifications off or back on.", Pick),
        row("win_notif_calls_lock", "Reminders and calls on the lock screen", "Alarms, reminders and incoming calls show over the lock screen.", Toggle),
        row("win_notif_finish", "Suggest ways to finish setting up", "Windows' offers to get the most out of the PC after updates.", Toggle),
        // System > Storage.
        row("win_sense_when", "Run Storage Sense", "When it tidies up by itself.", Pick),
        row("win_sense_bin", "Empty the Recycle Bin", "Files that have been in it longer than this.", Pick),
        row("win_sense_downloads", "Clear out Downloads", "Files you haven't opened for this long.", Pick),
        row("win_disks", "Disks & volumes", "Partitions, drive letters and formatting (Disk Management).", Button("Open")),
        row("win_storage_spaces", "Storage Spaces", "Pools of drives that act as one.", Button("Open")),
        // System > Advanced.
        row("win_dev_mode", "Developer Mode", "Install apps from any source and use developer features (Windows asks for permission).", Toggle),
        row("win_sudo", "Sudo", "Run a command as administrator from an ordinary terminal (Windows asks for permission to change).", Pick),
        row("win_terminal", "Terminal", "Which app console programs open in.", Pick),
        row("win_ps_scripts", "Run local PowerShell scripts", "Unsigned scripts made on this PC run; downloaded ones still need signing (RemoteSigned, for you only).", Toggle),
        row("win_long_paths", "Long paths", "Paths longer than 260 characters work in apps that support them (Windows asks for permission).", Toggle),
        row("win_empty_drives", "Show empty drives", "Card readers and disc drives with nothing in them.", Toggle),
        row("win_super_hidden", "Show protected system files", "Windows' own hidden files. Leave off unless you know you need them.", Toggle),
        // System > About, Activation, Sign-in.
        row("win_activation", "Activation", "Windows' activation and product key.", Button("Open")),
        row("win_bitlocker", "Device encryption", "BitLocker for each drive.", Button("Open")),
        row("win_dynamic_lock", "Dynamic lock", "Locks the PC when your paired phone goes out of Bluetooth range.", Toggle),
        row("win_restart_apps", "Restart apps after signing in", "Apps open when you signed out or restarted come back.", Toggle),
        // System > Windows Update.
        row("win_wu_pause", "Pause updates", "", Pick),
        row("win_wu_hours_auto", "Set active hours automatically", "Windows learns when you use the PC and won't restart then.", Toggle),
        row("win_wu_hours_start", "Active from", "Up to 18 hours.", Pick),
        row("win_wu_hours_end", "Active until", "", Pick),
        row("win_wu_asap", "Get the latest updates as soon as they're ready", "New features as they roll out, not when your PC's turn comes.", Toggle),
        row("win_wu_other", "Updates for other Microsoft products", "Office and the like, with Windows' updates.", Toggle),
        row("win_wu_expedite", "Get me up to date", "Restarts as soon as it can (even in active hours) to finish updating.", Toggle),
        row("win_wu_metered", "Download over metered connections", "Updates download even on a capped connection.", Toggle),
        row("win_wu_restart_note", "Tell me when a restart is needed", "A notification before Windows restarts to finish an update.", Toggle),
        row("win_wu_history", "Update history", "What Windows Update installed, and whether it worked.", Button("Show")),
        row("win_wu_uninstall", "Uninstall updates", "Installed updates are listed with the programs.", Button("Open")),
        // Network & internet.
        row("win_net_profile", "Network profile", "Private lets this PC be found and share; Public hides it (Windows asks for permission to change).", Pick),
        row("win_net_discovery", "Network discovery", "This PC sees, and is seen by, other devices on this network.", Toggle),
        row("win_net_files", "File and printer sharing", "Others on this network can use what this PC shares.", Toggle),
        // Bluetooth & devices.
        row("win_bt_swift", "Swift Pair", "A notification to connect when a Bluetooth device in pairing mode is near.", Toggle),
        row("win_printer_default", "Let Windows manage my default printer", "The default is the printer you used last where you are.", Toggle),
        row("win_usb_errors", "Notify me about USB problems", "When a USB device has trouble connecting.", Toggle),
        row("win_usb_weak", "Slow USB charging", "A notification when this PC charges slowly over USB.", Toggle),
        row("win_autoplay_all", "Use AutoPlay for all media and devices", "Windows' own switch: off, plugging something in does nothing by itself.", Toggle),
        row("win_hand", "Handedness", "Which side of the pen menus open on, so your hand doesn't cover them.", Pick),
        row("win_pen_effects", "Pen visual effects", "Ripples where the pen taps.", Toggle),
        row("win_pen_cursor", "Pen cursor", "A dot under the pen as it hovers.", Toggle),
        // Touchpad, Windows' own.
        row("win_tp_with_mouse", "Leave the touchpad on when a mouse is connected", "", Toggle),
        row("win_tp_speed", "Cursor speed", "", slider(1.0, 20.0, 1.0, Unit::Count)),
        row("win_tp_sensitivity", "Touchpad sensitivity", "How soon after typing taps count (less sensitive ignores more).", Pick),
        row("win_tp_tap", "Tap with a single finger to single-click", "", Toggle),
        row("win_tp_two_tap", "Tap with two fingers to right-click", "", Toggle),
        row("win_tp_tap_drag", "Tap twice and drag to select several", "", Toggle),
        row("win_tp_corner", "Press the lower right corner to right-click", "", Toggle),
        row("win_tp_scroll", "Drag two fingers to scroll", "", Toggle),
        row(
            "win_tp_scroll_dir",
            "Scrolling direction",
            "Which way the page goes when your fingers go down.",
            Choice(&[("up", "Down scrolls up"), ("down", "Down scrolls down")]),
        ),
        row("win_tp_zoom", "Pinch to zoom", "", Toggle),
        row("win_tp_haptics", "Haptic feedback", "The touchpad clicks back when you press it.", Toggle),
        row("win_tp_intensity", "Intensity", "", slider(0.0, 100.0, 5.0, Unit::Count)),
        row("win_tp_force", "Click force", "How hard a press has to be to click.", slider(0.0, 100.0, 5.0, Unit::Count)),
        row("win_tp_3swipe", "Three-finger swipes", "What Windows' own gesture does (with Explorer as the shell).", Pick),
        row("win_tp_3tap", "Three-finger tap", "", Pick),
        row("win_tp_4swipe", "Four-finger swipes", "", Pick),
        row("win_tp_4tap", "Four-finger tap", "", Pick),
        row("win_tp_more", "More touchpad settings", "The touchpad maker's own settings, where it has them (Mouse properties).", Button("Open")),
        // Touchpad, Cascade's own gestures (see `gestures`).
        row(
            "win_gestures",
            "Cascade's gestures",
            "Three and four fingers open Cascade's Task View, desktop, Start and panels. Cascade takes a gesture when it's the shell, or when Windows' own is set to Nothing below.",
            Toggle,
        ),
        row("win_gesture_3_up", "Three fingers up", "", Pick),
        row("win_gesture_3_down", "Three fingers down", "", Pick),
        row("win_gesture_3_side", "Three fingers left or right", "", Pick),
        row("win_gesture_3_tap", "Three-finger tap", "", Pick),
        row("win_gesture_4_up", "Four fingers up", "", Pick),
        row("win_gesture_4_down", "Four fingers down", "", Pick),
        row("win_gesture_4_side", "Four fingers left or right", "", Pick),
        row("win_gesture_4_tap", "Four-finger tap", "", Pick),
        // Personalisation.
        row("win_fonts", "Fonts", "The fonts installed, to look through, add or remove.", Button("Open")),
        // Apps.
        row("win_app_source", "Choose where to get apps", "Windows asks for permission to change it.", Pick),
        // Gaming.
        row("win_game_controller", "Open Game Bar with a controller", "The Xbox button on a controller opens it.", Toggle),
        // Time & language.
        row("win_dst", "Adjust for daylight saving time automatically", "", Toggle),
        row("win_region", "Country or region", "Apps and Windows may show local content from here.", Pick),
        row("win_format", "Regional format", "Dates, times, numbers and currency as written there (in your languages).", Pick),
        row("win_type_suggest", "Text suggestions on the physical keyboard", "Words to finish as you type, above where you're typing.", Toggle),
        row("win_type_multi", "Multilingual text suggestions", "Suggestions in every language you've added.", Toggle),
        row("win_type_autocorrect", "Autocorrect misspelled words", "As you type (the touch keyboard and Windows' text boxes).", Toggle),
        row("win_type_spelling", "Highlight misspelled words", "", Toggle),
        row("win_type_insights", "Typing insights", "Windows keeps count of words autocorrected and suggested, on this PC.", Toggle),
        // Accessibility.
        row("win_touch_points", "Touch indicator", "A circle where you touch the screen.", Toggle),
        row("win_sound_flash", "Flash the screen for alerts", "Sounds Windows makes also flash the screen.", Toggle),
        row("win_mouse_keys", "Mouse keys", "Move the pointer with the number pad.", Toggle),
        row("win_magnifier_step", "Magnifier zoom steps", "How far each Win++ or Win+- zooms.", Pick),
        row("win_magnifier_invert", "Invert colours in Magnifier", "", Toggle),
        row("win_narrator_key", "Narrator shortcut", "Win+Ctrl+Enter turns Narrator on and off.", Toggle),
        row("win_voice_access", "Voice access", "Control the PC and type with your voice.", Button("Open")),
        // Privacy & security.
        row("win_search_history", "Search history on this PC", "Windows' search remembers what you looked for.", Toggle),
        row("win_search_msa", "Search your Microsoft account", "Windows' search includes OneDrive, Outlook and Bing results from your account.", Toggle),
        row("win_search_aad", "Search your work or school account", "", Toggle),
        row("win_voice_activation", "Voice activation", "Apps may listen for their wake word.", Toggle),
        row("win_cap_callhistory", "Call history", "", Toggle),
        row("win_cap_ai", "Generative AI", "Apps may use Windows' own AI models (text and pictures).", Toggle),
    ]
}
