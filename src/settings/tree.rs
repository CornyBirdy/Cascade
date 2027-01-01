//! Settings as Windows 11 lays its own out: a short list of categories in
//! the sidebar, each a page of sub-pages to open, and those pages holding
//! the settings (some with sub-pages of their own). The settings themselves
//! are still the rows of the old pages (`rows`, by `SECTIONS` number); each
//! page here picks which of them it shows, in what order, under its own
//! headings. Their conditions (`shown`) stay with the page a row comes from.

use std::collections::HashMap;

use super::{heading, page, row, rows, Ctl, Row, SECTIONS};

/// Page numbers of this tree start here (after the old pages, search and setup).
pub const TREE: usize = 40;

/// How a page gets its rows.
#[derive(Clone, Copy)]
pub enum Body {
    /// Only its sub-pages, as a list to open.
    List,
    /// These rows, from whichever old page has them, in this order:
    /// "#Name" is a heading of this page's own, "@" is where the list of
    /// its sub-pages goes (after everything if it isn't there).
    Rows(&'static [&'static str]),
    /// Every row of an old page, as it was.
    Whole(usize),
}

pub struct Page {
    /// Its row's key on its parent's page (and in search): "pg_" and a name.
    pub key: &'static str,
    pub title: &'static str,
    /// The line under its title on its parent's list.
    pub desc: &'static str,
    /// A glyph of Windows' icon font, or 0 for one drawn (see `Settings::page_icon`).
    pub icon: u32,
    /// The page it's on ("" for the sidebar's).
    pub parent: &'static str,
    pub body: Body,
}

const fn list(key: &'static str, title: &'static str, desc: &'static str, icon: u32, parent: &'static str) -> Page {
    Page { key, title, desc, icon, parent, body: Body::List }
}

const fn part(
    key: &'static str,
    title: &'static str,
    desc: &'static str,
    icon: u32,
    parent: &'static str,
    keys: &'static [&'static str],
) -> Page {
    Page { key, title, desc, icon, parent, body: Body::Rows(keys) }
}

const fn whole(
    key: &'static str,
    title: &'static str,
    desc: &'static str,
    icon: u32,
    parent: &'static str,
    section: usize,
) -> Page {
    Page { key, title, desc, icon, parent, body: Body::Whole(section) }
}

/// Every page, each under its parent, in the order they're listed (search
/// lists what it finds in this order too).
pub const PAGES: &[Page] = &[
    whole("pg_home", "Home", "", 0xE80F, "", page::HOME),
    // Personalisation: how everything looks and moves.
    list("pg_personalise", "Personalisation", "Theme, colour, glass, background, mouse pointer, lock screen, motion and widgets", 0xE771, ""),
    part("pg_theme", "Theme & colour", "The theme, accent colour, and light or dark", 0xE790, "pg_personalise", &[
        "look_preview",
        "theme",
        "accent",
        "#Light and dark",
        "win_dark_apps",
        "win_dark_windows",
        "#Windows",
        "win_accent_bars",
        "win_transparency",
        "#Cascade's apps",
        "app_layers",
        "#Fonts",
        "win_fonts",
    ]),
    part("pg_glass", "Glass", "Corners, blur, refraction, tint and edge", 0xE81E, "pg_personalise", &[
        "corners",
        "acrylic",
        "refraction",
        "accent_glass",
        "#Tint and edge",
        "taskbar_opacity",
        "start_opacity",
        "theme_edge",
        "taskbar_corners",
    ]),
    part("pg_background", "Background", "The desktop's picture and how it fits", 0xE8B9, "pg_personalise", &[
        "win_wallpaper",
        "win_wallpaper_fit",
    ]),
    part("pg_pointer", "Mouse pointer", "Its shape, colour, finish and size, and downloaded cursor packs", 0xE8B0, "pg_personalise", &[
        "cursor_preview",
        "cursor_look",
        "cursor_colour_look",
        "cursor_custom",
        "cursor_finish",
        "cursor_edge",
        "win_cursor_size",
        "win_mouse_shadow",
        "#From elsewhere",
        "cursor_pack_pick",
        "win_mouse_pointers",
    ]),
    whole("pg_lock", "Lock screen", "Cascade's lock, its clock, and Windows' lock screen picture", 0xE72E, "pg_personalise", page::LOCK),
    part("pg_motion", "Motion", "Animations, minimising and restoring, wobbly windows", 0xE768, "pg_personalise", &[
        "animations",
        "motion_cards",
        "min_look",
        "restore_look",
        "wobbly_strength",
        "wobbly_friction",
        "@",
        "#More",
        "desktop_osd",
        "max_fps",
    ]),
    part("pg_signin", "Sign-in animation", "How the taskbar, notch and icons come in when you sign in", 0xE785, "pg_motion", &[
        "login_look",
        "login_unlock",
        "login_try",
    ]),
    part("pg_widgets", "Widgets", "Taskbar, panel and desk dashboard widgets, weather, calendar and clocks", 0xE8A9, "pg_personalise", &[
        "widget_board",
        "#Widgets",
        "widget_visualizer",
        "widgets_columns",
        "desktops_style",
        "stats_seconds",
    ]),
    part("pg_weather", "Weather", "Location, units, and what clicking it opens", 0xE753, "pg_widgets", &[
        "weather",
        "weather_location",
        "fahrenheit",
        "weather_click",
        "weather_url",
    ]),
    part("pg_calendar", "Calendar and focus timer", "Your calendar's link, the countdown, and focus and break lengths", 0xE787, "pg_widgets", &[
        "#Calendar",
        "calendar_url",
        "calendar_soon",
        "#Focus timer",
        "focus_minutes",
        "break_minutes",
    ]),
    part("pg_clocks", "World clocks", "The places on the World clocks card", 0xE774, "pg_widgets", &[
        "world_clocks",
    ]),
    part("pg_widget_links", "Widgets working together", "Meetings pausing music or the focus timer, focus playing music", 0xE71B, "pg_widgets", &[
        "link_meeting_music",
        "link_meeting_focus",
        "link_focus_music",
    ]),
    part("pg_gpu", "Graphics cards", "Every graphics card (built-in too) on the taskbar and in the panel", 0xE7F4, "pg_widgets", &[
        "gpu_cards",
        "gpu_temp",
        "gpu_value",
        "gpu_label",
    ]),
    // Desktop: Cascade's own parts of the screen.
    list("pg_desktop", "Desktop", "Taskbar, Start menu, notch and shortcuts", 0, ""),
    part("pg_taskbar", "Taskbar", "Position, layout, what's on it, icons and the top bar", 0, "pg_desktop", &[
        "taskbar_preview",
        "dock",
        "taskbar_edge",
        "taskbar_layout",
        "taskbar_parts",
        "dock_icon_size",
        "dock_magnify",
        "dock_autohide",
        "taskbar_peek",
        "top_bar",
        "top_bar_autohide",
        "@",
        "#More",
        "hide_taskbar",
        "battery_percent",
        "status_click",
    ]),
    part("pg_taskbar_layout", "Layout, exactly", "Style, alignment, the Start button, padding and gaps, one at a time", 0xE8A9, "pg_taskbar", &[
        "taskbar_style",
        "taskbar_auto_full",
        "taskbar_align",
        "taskbar_start",
        "taskbar_tile",
        "taskbar_pad",
        "taskbar_gap",
    ]),
    part("pg_taskbar_screens", "Other screens", "A taskbar on each screen, its apps, clock and edge", 0xE7F4, "pg_taskbar", &[
        "taskbar_screens",
        "taskbar_screen_apps",
        "taskbar_screen_clock",
        "taskbar_screen_search",
        "taskbar_screen_running",
        "taskbar_screen_edge",
    ]),
    part("pg_start", "Start menu", "Layout, the left column, search and the Win key", 0, "pg_desktop", &[
        "start_preview",
        "launcher",
        "launcher_win_key",
        "start_layout",
        "start_board",
        "start_web_search",
        "file_index",
        "@",
        "#Admin apps",
        "admin_helper",
    ]),
    part("pg_start_parts", "What Start shows", "All apps, the sidebar, tools, rows and columns, height and position", 0xE71D, "pg_start", &[
        "start_show_all_apps",
        "start_show_sidebar",
        "start_sidebar_compact",
        "start_show_tools",
        "start_tools_place",
        "start_search_tools",
        "start_search_files",
        "start_search_recent",
        "start_columns",
        "start_pinned_rows",
        "start_height",
        "start_position",
    ]),
    part("pg_start_sidebar", "Sidebar", "The account button, your picture and the folder shortcuts", 0xE77B, "pg_start", &[
        "start_show_profile",
        "profile_picture_choose",
        "profile_picture_clear",
        "start_show_cascade",
        "#Shortcuts",
        "start_place_settings",
        "start_place_explorer",
        "start_place_downloads",
        "start_place_documents",
        "start_place_pictures",
        "start_place_music",
        "start_place_videos",
        "start_place_network",
    ]),
    part("pg_start_shortcuts", "Your shortcuts", "Apps, files, folders and websites you've added to Start", 0xE710, "pg_start", &[
        "start_add_shortcut",
        "start_remove_shortcut",
    ]),
    part("pg_notch", "Notch", "Shape, size, music, pop-ups and how it opens", 0, "pg_desktop", &[
        "notch",
        "notch_shape",
        "scale",
        "clock_seconds",
    ]),
    part("pg_notch_music", "Music and live activity", "What the notch shows while music or the focus timer plays", 0xE768, "pg_notch", &[
        "live_activity",
        "visualizer",
        "lip_visualizer",
    ]),
    part("pg_notch_popups", "Pop-ups", "Volume, brightness, charger and USB devices", 0xEA8F, "pg_notch", &[
        "notch_popups",
        "hide_windows_flyout",
        "usb_popups",
        "usb_unplug",
        "edit_devices",
    ]),
    part("pg_notch_shape", "Shape and place", "Style, edge, place along it, and the lip's size", 0xE8A9, "pg_notch", &[
        "notch_style",
        "notch_edge",
        "notch_position",
        "lip_width",
        "lip_height",
        "idle_width",
    ]),
    part("pg_notch_behaviour", "Behaviour", "Hover delay, fullscreen apps, scrolling and the volume mixer", 0xE713, "pg_notch", &[
        "expand_delay_ms",
        "notch_fullscreen",
        "scroll_volume",
        "controls_mixer",
        "quick_more",
    ]),
    part("pg_keys", "Windows & shortcuts", "Super drag, snapping, Alt+Tab, drawing on the screen and the Win+key menus", 0xE765, "pg_desktop", &[
        "super_drag",
        "snap_drag",
        "alt_tab",
        "alt_tab_look",
        "#Draw on screen",
        "annotate",
        "annotate_key",
    ]),
    part("pg_win_keys", "Win+key menus", "Win+N, Win+A, Win+V, Win+Tab and Win+R in Cascade's look", 0xE765, "pg_keys", &[
        "shortcut_win_n",
        "shortcut_win_a",
        "shortcut_win_v",
        "shortcut_win_tab",
        "run_box",
        "run_open",
        "shortcuts_note",
    ]),
    // Scenes: when something happens, do something (see `crate::scenes`).
    part("pg_scenes", "Scenes", "When something happens, change your settings and put them back after", 0xE945, "", &[
        "scenes",
    ]),
    // System: Windows' own settings for this PC.
    list("pg_system", "System", "Display, sound, power, storage, notifications, time and accessibility", 0xE770, ""),
    part("pg_display", "Display", "Screens, scale, resolution, refresh rate and night light", 0xE7F4, "pg_system", &[
        "win_arrange",
        "win_identify",
        "win_screen",
        "win_layout",
        "win_primary",
        "#Scale & layout",
        "win_scale",
        "win_resolution",
        "win_refresh",
        "win_orientation",
        "win_hdr",
        "win_display_info",
        "#Brightness & colour",
        "win_brightness",
        "@",
        "#More",
        "win_video_enhance",
        "win_gpu_note",
    ]),
    part("pg_night", "Night light", "Warmer colours at night, how warm and when", 0xE708, "pg_display", &[
        "win_night",
        "win_night_strength",
        "win_night_schedule",
    ]),
    part("pg_crossing", "Moving between screens", "The pointer, wallpaper and windows across screens of different sizes", 0xE962, "pg_display", &[
        "mouse_match",
        "mouse_align",
        "screen_inches",
        "wallpaper_match",
        "drag_match",
        "screens_info",
    ]),
    part("pg_sound", "Sound", "Output, input, each device, and the auto ducker", 0xE767, "pg_system", &[
        "#Output",
        "win_output",
        "win_volume",
        "#Input",
        "win_input",
        "win_mic",
        "@",
        "#More",
        "win_snd_disabled",
        "win_snd_mono",
        "win_snd_ducking",
        "win_mixer",
        "win_sound_cpl",
    ]),
    part("pg_sound_out", "Output device", "One output's level, balance, format and defaults", 0xE767, "pg_sound", &[
        "win_snd_out_dev",
        "win_snd_out_vol",
        "win_snd_out_bal",
        "win_snd_out_mute",
        "win_snd_out_format",
        "win_snd_out_default",
        "win_snd_out_comm",
        "win_snd_out_disable",
    ]),
    part("pg_sound_in", "Input device", "One microphone's level, format and defaults", 0xE720, "pg_sound", &[
        "win_snd_in_dev",
        "win_snd_in_vol",
        "win_snd_in_mute",
        "win_snd_in_format",
        "win_snd_in_default",
        "win_snd_in_comm",
        "win_snd_in_disable",
    ]),
    part("pg_ducker", "Auto ducker", "Turn other apps down while one is making sound", 0xE7F6, "pg_sound", &[
        "ducker",
        "ducker_trigger",
        "ducker_targets",
        "ducker_threshold",
        "ducker_attack",
        "ducker_level",
        "ducker_release",
    ]),
    part("pg_notifications", "Notifications", "Do not disturb, app notifications and their sounds", 0xEA8F, "pg_system", &[
        "win_dnd",
        "win_dnd_schedule",
        "win_dnd_fullscreen",
        "win_toasts",
        "win_app_notifs",
        "win_notif_sounds",
        "win_notif_lock",
        "win_notif_calls_lock",
        "#Additional settings",
        "win_notif_finish",
    ]),
    part("pg_power", "Power & battery", "Power mode, sleep, energy saver, buttons and the lid", 0xE7E8, "pg_system", &[
        "win_battery",
        "win_power_mode",
        "win_power_plan",
        "@",
        "#More",
        "win_signin_wake",
        "win_power_cpl",
    ]),
    part("pg_power_sleep", "Screen and sleep", "When the screen turns off, and when the PC sleeps or hibernates", 0xE708, "pg_power", &[
        "#Plugged in",
        "win_screen_ac",
        "win_sleep_ac",
        "win_hibernate_ac",
        "#On battery",
        "win_screen_dc",
        "win_sleep_dc",
        "win_hibernate_dc",
    ]),
    part("pg_power_saver", "Energy saver", "When it comes on, and what Cascade turns down on battery", 0xE7E8, "pg_power", &[
        "win_saver_at",
        "win_saver_dim",
        "battery_saver",
    ]),
    part("pg_power_buttons", "Buttons and lid", "What the power and sleep buttons and closing the lid do", 0xE7E8, "pg_power", &[
        "win_pbutton_ac",
        "win_pbutton_dc",
        "win_sbutton_ac",
        "win_lid_ac",
        "win_lid_dc",
    ]),
    part("pg_storage", "Storage", "Space on each drive, the disk viewer and Storage Sense", 0xEDA2, "pg_system", &[
        "win_storage",
        "win_diskmap",
        "win_storage_sense",
        "win_sense_when",
        "win_sense_bin",
        "win_sense_downloads",
        "win_cleanup",
        "#Advanced storage settings",
        "win_disks",
        "win_storage_spaces",
    ]),
    part("pg_multitask", "Multitasking", "Snapping, snap layouts, shaking and clipboard history", 0xE7C4, "pg_system", &[
        "win_snap",
        "win_snap_layouts",
        "win_snap_suggest",
        "win_shake",
        "win_clip_history",
    ]),
    part("pg_explorer", "File Explorer", "File extensions, hidden files, recent files and the view", 0xE8B7, "pg_system", &[
        "win_file_ext",
        "win_hidden",
        "win_recent_items",
        "win_full_path",
        "win_compact_view",
        "win_empty_drives",
        "win_super_hidden",
    ]),
    part("pg_time", "Time & language", "Time zone, region, formats, keyboard layouts and typing", 0xE774, "pg_system", &[
        "#Date & time",
        "win_time_auto",
        "win_tz_auto",
        "win_timezone",
        "win_dst",
        "win_time_sync",
        "win_time_cpl",
        "#Formats",
        "win_time_24h",
        "win_time_date",
        "win_time_week",
        "#Language & region",
        "win_region",
        "win_format",
        "win_layouts",
        "win_intl",
        "#Typing",
        "win_type_suggest",
        "win_type_multi",
        "win_type_autocorrect",
        "win_type_spelling",
        "win_type_insights",
    ]),
    list("pg_access", "Accessibility", "Text size, pointer, high contrast, sticky keys and tools", 0xE776, "pg_system"),
    part("pg_vision", "Vision", "Text size, pointer size, scrollbars, contrast and colour filters", 0xE890, "pg_access", &[
        "win_acc_text",
        "win_acc_pointer",
        "win_acc_caret",
        "win_acc_anim",
        "win_acc_scrollbars",
        "win_acc_notif",
        "win_acc_contrast",
        "win_acc_colour",
        "win_touch_points",
    ]),
    part("pg_hearing", "Hearing", "Alerts you can see as well as hear", 0xE7F6, "pg_access", &["win_sound_flash"]),
    part("pg_access_keys", "Keyboard", "Sticky, filter and toggle keys", 0xE765, "pg_access", &[
        "win_acc_sticky",
        "win_acc_sticky_shortcut",
        "win_acc_filter",
        "win_acc_toggle",
        "#Mouse",
        "win_mouse_keys",
    ]),
    part("pg_access_tools", "Tools", "Magnifier, Narrator, the on-screen keyboard and more", 0xE90F, "pg_access", &[
        "win_magnifier",
        "win_magnifier_step",
        "win_magnifier_invert",
        "win_narrator",
        "win_narrator_key",
        "win_voice_access",
        "win_osk",
        "win_ease",
    ]),
    part("pg_about_pc", "About", "This PC's name, hardware and accounts", 0xE946, "pg_system", &[
        "win_about",
        "win_rename",
        "win_account",
        "win_accounts",
        "win_lock",
        "#Sign-in",
        "win_dynamic_lock",
        "win_restart_apps",
        "#Windows",
        "win_activation",
        "win_bitlocker",
    ]),
    part("pg_advanced", "Advanced", "Remote Desktop, Device Manager, environment variables and recovery", 0xE90F, "pg_system", &[
        "win_rdp",
        "win_devmgr",
        "win_env",
        "win_sysprops",
        "win_taskmgr",
        "#For developers",
        "win_dev_mode",
        "win_sudo",
        "win_terminal",
        "win_ps_scripts",
        "win_long_paths",
        "#Recovery",
        "win_restore",
        "win_advanced_startup",
        "win_reset_pc",
    ]),
    part("pg_winupdate", "Windows Update", "Check, pause, active hours, advanced options and history", 0xE895, "pg_system", &[
        "win_update",
        "win_wu_pause",
        "#Active hours",
        "win_wu_hours_auto",
        "win_wu_hours_start",
        "win_wu_hours_end",
        "#Advanced options",
        "win_wu_asap",
        "win_wu_other",
        "win_wu_expedite",
        "win_wu_metered",
        "win_wu_restart_note",
        "#History",
        "win_wu_history",
        "win_wu_uninstall",
    ]),
    // Network & devices.
    list("pg_devices", "Network & devices", "Wi-Fi, IP and DNS, Bluetooth, mouse, keyboard, pen tablet and Quick Share", 0xE772, ""),
    part("pg_network", "Network & internet", "Wi-Fi, joining networks, IP and DNS, hotspot and proxy", 0xE701, "pg_devices", &[
        "win_net_info",
        "win_wifi",
        "win_wifi_info",
        "win_metered",
        "win_airplane",
        "#Sharing",
        "win_net_profile",
        "win_net_discovery",
        "win_net_files",
        "@",
        "#More",
        "win_vpn",
        "win_ncpa",
        "win_net_reset",
    ]),
    part("pg_join", "Join a network", "Networks in range, and the ones Windows remembers", 0xE701, "pg_network", &[
        "win_join_ssid",
        "win_join_pw",
        "win_join",
        "win_known",
    ]),
    part("pg_adapter", "IP and DNS", "Each adapter's address, DNS servers and DNS over HTTPS", 0xE839, "pg_network", &[
        "win_adapter",
        "win_adapter_info",
        "win_ip_mode",
        "win_ip_addr",
        "win_ip_mask",
        "win_ip_gateway",
        "win_dns_mode",
        "win_dns_preset",
        "win_dns1",
        "win_dns2",
        "win_doh",
        "win_ip_save",
    ]),
    part("pg_hotspot", "Mobile hotspot", "Share this PC's internet over Wi-Fi", 0xE701, "pg_network", &[
        "win_hotspot",
        "win_hotspot_from",
        "win_hotspot_name",
        "win_hotspot_pw",
        "win_hotspot_band",
        "win_hotspot_security",
        "win_hotspot_saver",
        "win_hotspot_devices",
    ]),
    part("pg_proxy", "Proxy", "Automatic detection, a setup script, or a proxy server", 0xE774, "pg_network", &[
        "win_proxy_auto",
        "win_proxy_script_on",
        "win_proxy_script",
        "win_proxy_manual",
        "win_proxy_server",
        "win_proxy_bypass",
    ]),
    part("pg_bluetooth", "Bluetooth & printers", "Pair devices, and printers and scanners", 0xE702, "pg_devices", &[
        "win_bt",
        "win_bt_list",
        "win_bt_swift",
        "win_printers",
        "win_printer_default",
    ]),
    part("pg_mouse", "Mouse", "Speed, acceleration, scrolling, the buttons and the pointer", 0xE962, "pg_devices", &[
        "win_mouse_primary",
        "win_mouse_speed",
        "win_mouse_precision",
        "win_mouse_wheel",
        "win_mouse_sideways",
        "win_mouse_inactive",
        "win_mouse_dblclick",
        "#Pointer",
        "win_mouse_trails",
        "win_mouse_sonar",
        "win_mouse_vanish",
        "win_mouse_snap",
    ]),
    part("pg_touchpad", "Touchpad", "Taps, scrolling, gestures: Windows' own and Cascade's", 0xEFA5, "pg_devices", &[
        "win_tp_with_mouse",
        "win_tp_speed",
        "#Taps",
        "win_tp_sensitivity",
        "win_tp_tap",
        "win_tp_two_tap",
        "win_tp_tap_drag",
        "win_tp_corner",
        "#Scroll & zoom",
        "win_tp_scroll",
        "win_tp_scroll_dir",
        "win_tp_zoom",
        "#Feel",
        "win_tp_haptics",
        "win_tp_intensity",
        "win_tp_force",
        "#Gestures",
        "win_gestures",
        "win_gesture_3_up",
        "win_gesture_3_down",
        "win_gesture_3_side",
        "win_gesture_3_tap",
        "win_gesture_4_up",
        "win_gesture_4_down",
        "win_gesture_4_side",
        "win_gesture_4_tap",
        "#Windows' own gestures",
        "win_tp_3swipe",
        "win_tp_3tap",
        "win_tp_4swipe",
        "win_tp_4tap",
        "win_tp_more",
    ]),
    part("pg_pen", "Pen & Windows Ink", "Handedness, and what shows where the pen is", 0xEDC6, "pg_devices", &[
        "win_hand",
        "win_pen_effects",
        "win_pen_cursor",
    ]),
    part("pg_usb", "USB", "Notifications about USB problems and slow charging", 0xECF0, "pg_devices", &[
        "win_usb_errors",
        "win_usb_weak",
    ]),
    part("pg_keyboard", "Keyboard", "Key repeat and the text cursor", 0xE765, "pg_devices", &[
        "win_kb_delay",
        "win_kb_rate",
        "win_kb_blink",
        "win_kb_cues",
    ]),
    part("pg_tablet", "Pen tablet", "Cascade's own driver: pressure, the pen's buttons and the tablet's", 0xE70F, "pg_devices", &[
        "tablet",
        "tablet_mode",
        "tablet_screen",
        "tablet_keep_shape",
        "tablet_left",
        "tablet_curve",
        "tablet_test",
        "#Pen buttons",
        "tablet_lower",
        "tablet_lower_keys",
        "tablet_upper",
        "tablet_upper_keys",
        "tablet_hold_click",
    ]),
    part("pg_tablet_keys", "Tablet buttons", "What each of the tablet's own buttons does", 0xE70F, "pg_tablet", &[
        "tablet_keys_note",
        "tablet_key1",
        "tablet_key2",
        "tablet_key3",
        "tablet_key4",
        "tablet_key5",
        "tablet_key6",
        "tablet_key7",
        "tablet_key8",
        "tablet_key9",
        "tablet_key10",
        "tablet_key11",
        "tablet_key12",
    ]),
    part("pg_quickshare", "Quick Share", "Send and receive files with phones and PCs nearby", 0xE72D, "pg_devices", &[
        "quickshare",
        "quickshare_send",
        "quickshare_accept",
        "quickshare_name",
        "quickshare_folder",
        "quickshare_menus",
    ]),
    part("pg_autoplay", "AutoPlay", "What happens when a drive, memory card or disc goes in", 0xE88E, "pg_devices", &[
        "win_autoplay_all",
        "autoplay",
        "autoplay_forget",
    ]),
    // Apps & gaming.
    list("pg_apps", "Apps & gaming", "Installed apps, startup apps, default apps and gaming", 0xE71D, ""),
    part("pg_installed", "Installed apps", "Uninstall apps, startup apps and Windows features", 0xE71D, "pg_apps", &[
        "win_uninstall",
        "win_startup",
        "win_appwiz",
        "win_features",
        "#Advanced app settings",
        "win_app_source",
    ]),
    part("pg_defaults", "Default apps", "What opens folders, pictures and each kind of file", 0xE7AC, "pg_apps", &[
        "file_manager",
        "photo_viewer",
        "win_defaults",
        "win_defaults_note",
    ]),
    part("pg_gaming", "Gaming", "Game Mode, Game Bar and graphics", 0xE7FC, "pg_apps", &[
        "#Gaming",
        "win_game_mode",
        "win_game_bar",
        "win_game_controller",
        "win_game_capture",
        "#Graphics",
        "win_gpu_add",
        "win_gpu_list",
        "win_gpu_hags",
        "win_gpu_windowed",
        "win_gpu_vrr",
        "win_gpu_autohdr",
    ]),
    // The rest of game clips' settings are in Clips (see `apps::clipset`).
    part("pg_clips", "Game clips", "Save the last moments of a game, record and bookmark with hotkeys", 0xE714, "pg_apps", &[
        "clips_capture",
        "clips_app",
    ]),
    // Privacy & security.
    list("pg_privacy", "Privacy & security", "App permissions, advertising, telemetry and debloat", 0xEA18, ""),
    part("pg_privacy_general", "General", "Advertising ID, launch tracking, tailored tips and online speech", 0xEA18, "pg_privacy", &[
        "win_ad_id",
        "win_track_launches",
        "win_tailored",
        "win_speech",
    ]),
    part("pg_search_perm", "Search", "Search history, and searching your accounts", 0xE721, "pg_privacy", &[
        "win_search_history",
        "win_search_msa",
        "win_search_aad",
    ]),
    part("pg_permissions", "App permissions", "Camera, microphone, location, files and more", 0xE72E, "pg_privacy", &[
        "win_camera",
        "win_mic_access",
        "win_location",
        "win_voice_activation",
        "#Your things",
        "win_cap_contacts",
        "win_cap_calendar",
        "win_cap_calls",
        "win_cap_callhistory",
        "win_cap_account",
        "win_cap_email",
        "win_cap_messaging",
        "win_cap_tasks",
        "win_cap_notifications",
        "#Files and folders",
        "win_cap_documents",
        "win_cap_pictures",
        "win_cap_videos",
        "win_cap_music",
        "win_cap_downloads",
        "win_cap_files",
        "#Screen and devices",
        "win_cap_screenshots",
        "win_cap_borders",
        "win_cap_radios",
        "win_cap_bluetooth",
        "win_cap_usb",
        "win_cap_motion",
        "win_cap_diagnostics",
        "win_cap_ai",
    ]),
    whole("pg_debloat", "Debloat", "Telemetry, Copilot, Recall, ads and suggestions", 0xE74D, "pg_privacy", page::DEBLOAT),
    // Cascade itself.
    list("pg_cascade", "Cascade", "Starting up, the shell, features, updates and Cascade's files", 0xE713, ""),
    part("pg_general", "General", "Start with Windows, run as the shell, fullscreen and priority", 0xE713, "pg_cascade", &[
        "autostart",
        "shell_mode",
        "hide_in_fullscreen",
        "setup_run",
        "#Performance",
        "priority",
    ]),
    whole("pg_features", "Features", "Everything Cascade can do: turn it on or off, install more, update and remove", 0xE734, "pg_cascade", page::FEATURES),
    part("pg_packages", "Add your own", "Install a package from a link or a zip, or make one", 0xE7B8, "pg_features", &[
        "packages",
    ]),
    part("pg_updates", "Updates", "New builds of Cascade, and where they come from", 0xE895, "pg_cascade", &[
        "update_check_now",
        "update_now",
        "update_check",
        "#More",
        "update_branch",
        "github_token",
    ]),
    whole("pg_changelog", "What's new", "What changed in the latest builds of Cascade", 0xE81C, "pg_cascade", page::CHANGELOG),
    part("pg_cascade_files", "Files and data", "The config file, the data folder and Windows Security", 0xE8B7, "pg_cascade", &[
        "open_config",
        "open_folder",
        "defender_exclude",
    ]),
    part("pg_about", "About Cascade", "Its build, and how much of the PC it uses", 0xE946, "pg_cascade", &["about", "resources"]),
];

const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// The number of page `key` (checked as Cascade is built).
pub const fn id(key: &str) -> usize {
    let mut i = 0;
    while i < PAGES.len() {
        if same(PAGES[i].key, key) {
            return TREE + i;
        }
        i += 1;
    }
    panic!("no such settings page");
}

/// The pages other code opens.
pub const HOME: usize = id("pg_home");
pub const PERSONALISE: usize = id("pg_personalise");
pub const DESKTOP: usize = id("pg_desktop");
pub const THEME: usize = id("pg_theme");
pub const BACKGROUND: usize = id("pg_background");
pub const LOCK: usize = id("pg_lock");
pub const MOTION: usize = id("pg_motion");
pub const TASKBAR: usize = id("pg_taskbar");
pub const START: usize = id("pg_start");
pub const NOTCH: usize = id("pg_notch");
pub const WIDGETS: usize = id("pg_widgets");
pub const KEYS: usize = id("pg_keys");
pub const SCENES: usize = id("pg_scenes");
pub const SYSTEM: usize = id("pg_system");
pub const DISPLAY: usize = id("pg_display");
pub const NIGHT: usize = id("pg_night");
pub const SOUND: usize = id("pg_sound");
pub const NOTIFICATIONS: usize = id("pg_notifications");
pub const POWER: usize = id("pg_power");
pub const POWER_SAVER: usize = id("pg_power_saver");
pub const STORAGE: usize = id("pg_storage");
pub const MULTITASK: usize = id("pg_multitask");
pub const TIME: usize = id("pg_time");
pub const ACCESS: usize = id("pg_access");
pub const ABOUT_PC: usize = id("pg_about_pc");
pub const ADVANCED: usize = id("pg_advanced");
pub const NETWORK: usize = id("pg_network");
pub const PROXY: usize = id("pg_proxy");
pub const BLUETOOTH: usize = id("pg_bluetooth");
pub const MOUSE: usize = id("pg_mouse");
pub const DEVICES: usize = id("pg_devices");
pub const TOUCHPAD: usize = id("pg_touchpad");
pub const PEN: usize = id("pg_pen");
pub const USB: usize = id("pg_usb");
pub const WINUPDATE: usize = id("pg_winupdate");
pub const SEARCH_PERM: usize = id("pg_search_perm");
pub const INSTALLED: usize = id("pg_installed");
pub const DEFAULTS: usize = id("pg_defaults");
pub const APPS: usize = id("pg_apps");
pub const GAMING: usize = id("pg_gaming");
pub const PRIVACY: usize = id("pg_privacy");
pub const DEBLOAT: usize = id("pg_debloat");
pub const CASCADE: usize = id("pg_cascade");
pub const GENERAL: usize = id("pg_general");
pub const FEATURES: usize = id("pg_features");
pub const PACKAGES: usize = id("pg_packages");
pub const UPDATES: usize = id("pg_updates");
pub const CHANGELOG: usize = id("pg_changelog");
pub const ABOUT: usize = id("pg_about");

/// The sidebar: the pages with no parent.
#[cfg(test)]
pub fn sidebar() -> impl Iterator<Item = usize> {
    (TREE..TREE + PAGES.len()).filter(|&p| get(p).is_some_and(|g| g.parent.is_empty()))
}

/// Page `p`, if it's one of this tree's.
pub fn get(p: usize) -> Option<&'static Page> {
    p.checked_sub(TREE).and_then(|i| PAGES.get(i))
}

/// The page whose row key is `key` ("pg_…").
pub fn by_key(key: &str) -> Option<usize> {
    if !key.starts_with("pg_") {
        return None;
    }
    PAGES.iter().position(|p| p.key == key).map(|i| TREE + i)
}

/// The page page `p` is on.
pub fn parent(p: usize) -> Option<usize> {
    get(p).and_then(|g| by_key(g.parent))
}

/// The pages on page `p`, in order.
pub fn children(p: usize) -> impl Iterator<Item = usize> {
    let key = get(p).map_or("-", |g| g.key);
    (TREE..TREE + PAGES.len()).filter(move |&c| get(c).is_some_and(|g| g.parent == key))
}

/// The pages from the sidebar's down to `p` (its breadcrumbs).
pub fn path(p: usize) -> Vec<usize> {
    let mut out = vec![p];
    while let Some(up) = parent(*out.last().unwrap()) {
        out.push(up);
    }
    out.reverse();
    out
}

/// The sidebar page `p` is under.
pub fn top(p: usize) -> usize {
    path(p)[0]
}

/// Page `p`'s breadcrumbs as one line ("System › Display › Night light").
pub fn trail(p: usize) -> &'static str {
    thread_local! {
        static TRAILS: Vec<&'static str> = (TREE..TREE + PAGES.len())
            .map(|p| {
                let names: Vec<&str> = path(p).iter().filter_map(|&q| get(q)).map(|g| g.title).collect();
                &*Box::leak(names.join(" \u{203a} ").into_boxed_str())
            })
            .collect();
    }
    TRAILS.with(|t| t.get(p.wrapping_sub(TREE)).copied().unwrap_or(""))
}

/// Every row of the old pages by key, and the old page it's on (for its
/// conditions); a switch inside a row of pills is listed as its row's page.
struct Index {
    rows: HashMap<&'static str, Row>,
    from: HashMap<&'static str, usize>,
    /// The page of this tree each setting is shown on.
    home: HashMap<&'static str, usize>,
}

fn with_index<T>(f: impl FnOnce(&Index) -> T) -> T {
    thread_local! {
        static INDEX: Index = {
            let (mut rows_by, mut from) = (HashMap::new(), HashMap::new());
            for s in 0..SECTIONS.len() {
                for r in rows(s) {
                    if let Ctl::Chips(chips) = r.ctl {
                        for (k, _) in chips {
                            from.entry(*k).or_insert(s);
                        }
                    }
                    if !matches!(r.ctl, Ctl::Heading) {
                        from.entry(r.key).or_insert(s);
                        rows_by.entry(r.key).or_insert(r);
                    }
                }
            }
            let mut home = HashMap::new();
            for (i, p) in PAGES.iter().enumerate() {
                let keys: Vec<&'static str> = match p.body {
                    Body::List => Vec::new(),
                    Body::Rows(keys) => keys.to_vec(),
                    Body::Whole(s) => rows(s).iter().map(|r| r.key).collect(),
                };
                for k in keys {
                    home.entry(k).or_insert(TREE + i);
                }
            }
            Index { rows: rows_by, from, home }
        };
    }
    INDEX.with(f)
}

/// The old page row (or switch) `key` comes from.
pub fn from(key: &str) -> Option<usize> {
    with_index(|x| x.from.get(key).copied())
}

/// The page of this tree that shows setting `key`.
pub fn home_of(key: &str) -> Option<usize> {
    with_index(|x| x.home.get(key).copied())
}

/// The rows of page `p`: its settings, its headings, and a row to open each
/// of its sub-pages.
pub(super) fn page_rows(p: usize) -> Vec<Row> {
    let Some(g) = get(p) else { return Vec::new() };
    let links = || -> Vec<Row> {
        children(p)
            .filter_map(|c| get(c).map(|s| row(s.key, s.title, s.desc, Ctl::Open(c))))
            .collect()
    };
    match g.body {
        Body::List => links(),
        Body::Whole(s) => {
            let mut out: Vec<Row> = rows(s).into_iter().filter(|r| !matches!(r.ctl, Ctl::More)).collect();
            out.extend(links());
            out
        }
        Body::Rows(keys) => {
            let mut out = Vec::new();
            let mut listed = false;
            with_index(|x| {
                for &k in keys {
                    if k == "@" {
                        out.extend(links());
                        listed = true;
                    } else if let Some(name) = k.strip_prefix('#') {
                        out.push(heading(k, name));
                    } else if let Some(r) = x.rows.get(k) {
                        out.push(r.clone());
                    }
                }
            });
            if !listed {
                out.extend(links());
            }
            out
        }
    }
}

/// The page of this tree an old page number (or one of this tree's) means.
pub fn page_for(section: usize) -> usize {
    if get(section).is_some() {
        return section;
    }
    match section {
        0 => GENERAL,
        1 | page::LOOK => THEME,
        2 => NOTCH,
        3 => TASKBAR,
        4 => START,
        page::KEYS => KEYS,
        6 | 8 => WIDGETS,
        7 | page::DISPLAY => DISPLAY,
        9 => UPDATES,
        10 => ABOUT,
        page::SOUND => SOUND,
        page::NETWORK => NETWORK,
        page::DEVICES => DEVICES,
        page::APPS => APPS,
        page::GAMING => GAMING,
        page::POWER => POWER,
        page::TIME => TIME,
        page::ACCESS => ACCESS,
        page::PRIVACY => PRIVACY,
        page::DEBLOAT => DEBLOAT,
        page::SYSTEM => SYSTEM,
        page::MOTION => MOTION,
        page::FEATURES => FEATURES,
        page::LOCK => LOCK,
        page::CHANGELOG => CHANGELOG,
        _ => HOME,
    }
}
