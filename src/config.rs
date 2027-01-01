//! Plain `key = value` config at %APPDATA%\Cascade\config.ini.
//! Keys missing from an older file simply take their defaults.

use std::path::PathBuf;

/// Whether this start wrote the config for the first time (a new install):
/// Settings then opens on its first-run setup.
static FIRST_RUN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// True once, on the first start of a new install (see `FIRST_RUN`).
pub fn take_first_run() -> bool {
    FIRST_RUN.swap(false, std::sync::atomic::Ordering::Relaxed)
}

pub(crate) const DEFAULT: &str = "\
# Cascade config. Edit, save, then right-click the notch or tray icon > Reload config.

# ---- Look ----
# One look for the notch's lip, taskbar, Start menu, panels and Alt+Tab:
# acrylic or liquid_glass.
theme = acrylic
# The accent colour (the app in front, toggles, progress, today): windows (your
# Windows accent colour, followed when it changes) or one of your own, #RRGGBB.
accent = windows
# Tint the glass with the accent colour too, as Windows' Show accent colour
# on Start and taskbar setting does.
accent_glass = false
# How strongly the glass's edge catches the light (its outline, and the light
# gathered along it): 0 = none, 1 = as designed, 2 = twice as strong.
theme_edge = 1
# Liquid Glass: bend what's behind round the edge, like a lens (reads the
# screen just around each panel a few times a second; off draws it instead).
refraction = true

# ---- Notch ----
notch = true
# lip = a thin glass strip at the top of the screen that pulls the notch down
# when the pointer touches it; notch = the classic black notch, always there.
notch_style = lip
# Size of the lip in pixels at 100% scaling (its length along the edge, and
# how far it reaches out).
lip_width = 160
lip_height = 5
# Which edge of the main screen it sits on (top, bottom, left or right), and
# where along it: 0 = the left / top end, 0.5 = the middle, 1 = the right /
# bottom end.
notch_edge = top
notch_position = 0.5
# Hide the notch and dock while a fullscreen app or game is in front.
hide_in_fullscreen = true
# Keep the notch on top of fullscreen apps and games anyway (the taskbar still
# gets out of the way).
notch_fullscreen = false
# On battery (laptops), go easy on it: no visualizer bars, and
# the PC's stats read less often. Back to normal once it's plugged in.
battery_saver = false
# The mouse pointer, everywhere in Windows: windows (its own), rounded, soft,
# sharp or dot (Cascade's), or pack (a downloaded one, named in cursor_pack).
cursor_style = windows
# Cascade's pointers' colour: dark, light, accent (the accent colour) or custom
# (cursor_custom). cursor_finish: solid, glass or outline. cursor_edge, the
# line round them: thin, normal or thick.
cursor_colour = dark
cursor_custom = #8764B8
cursor_finish = solid
cursor_edge = normal
cursor_pack =
# Hold the Win key and drag a window by any part of it.
super_drag = true
# Draw on screen: hold annotate_key and draw over anything with the mouse; let
# go and it's gone. annotate_colour (the last one picked): red, yellow, green,
# blue, white or black.
annotate = false
annotate_key = Alt+Q
annotate_colour = red
# Every animation below at once (off: none of them, whatever they're set to).
animations = true
# Windows go into their taskbar button when minimised, and come back out of it.
min_animation = true
# How they go in and come out: windows (shrink into the button and fade) or
# mac (the genie: the window pours into its button).
min_style = windows
restore_style = windows
# Cascade's menus (in Files and everywhere) fade and slide in, and their highlight glides.
menu_animation = true
# Files: rows and tiles light up gently under the pointer (icons lift a little), and the list scrolls smoothly.
files_animation = true
# Windows bend like jelly while you drag them about.
wobbly = false
# How much they wobble (0.3 to 2), and how quickly they settle (0.1 to 1).
wobbly_strength = 1.0
wobbly_friction = 0.35
# Signing in: Cascade's taskbar, notch and desktop icons come in instead of
# popping up. login_style: rise (they rise and pop in), focus (as rise, over
# the wallpaper coming into focus from a blur), lift (as rise, under
# Cascade's lock lifting away) or fade (everything fades up from black).
# The cover of focus, lift and fade plays at sign-in in shell mode only
# (with Explorer as the shell its desktop is already up by then).
login_animation = true
login_style = rise
# Play it each time you unlock, too.
login_unlock = true
# Lock in Start, Win+X and the power menu first brings up Cascade's lock (the
# blurred wallpaper and the clock), then Windows locks. Windows' own lock and
# sign-in screens are Windows' and stay as they are.
lock_animation = true
# The clock on Cascade's lock: centre, stacked, corner or off.
lock_clock = centre
# Windows' lock screen picture: windows (whatever Windows has: Spotlight, a
# picture or a slideshow), or wallpaper (kept the same as your wallpaper).
lock_picture = windows
# The built-in pen tablet driver (10moon, Vinsa and their relatives).
# Quick Share: send and take files with Android phones and PCs nearby, over Wi-Fi.
quickshare = true
# The name others see (empty: this PC's name).
quickshare_name =
# Where what's received goes (empty: Downloads).
quickshare_folder =
# ask, or auto (accept without asking).
quickshare_accept = ask
# Share with Quick Share in right-click menus and Send to.
quickshare_menus = true
tablet = true
# ink (Windows Ink: a pen, with pressure) or mouse.
tablet_mode = ink
# all (every screen) or main.
tablet_screen = all
tablet_left = false
# Use the part of the tablet shaped like the screen, so circles stay round.
tablet_keep_shape = true
# How firm the pressure is: 1 as it comes, more needs a harder press.
tablet_firmness = 1.0
# How hard the pen has to press before it draws (0 to 0.3), and how hard is a full press (0.4 to 1).
tablet_tip = 0.04
tablet_full = 0.9
# What the pen's buttons do: right, middle, eraser or none.
tablet_lower = right
tablet_upper = middle
# With a button set to keys: the shortcut it presses (ctrl+z, shift, f5...).
tablet_lower_keys = ctrl+z
tablet_upper_keys = ctrl+y
# Windows' press and hold to right-click with the pen.
tablet_hold_click = true
# The tablet's own buttons (express keys), 1 to 12: a shortcut, or right, middle, eraser or none.
tablet_key1 = ctrl+z
tablet_key2 = ctrl+y
tablet_key3 = b
tablet_key4 = e
tablet_key5 = [
tablet_key6 = ]
tablet_key7 = ctrl+plus
tablet_key8 = ctrl+minus
tablet_key9 = space
tablet_key10 = ctrl+s
tablet_key11 = shift
tablet_key12 = alt
# Paint's pen smoothing (the Pen group shows with a pen or tablet plugged in;
# Paint's own Pen smoothing menu sets these). smooth (evens a shaky line, which
# trails the pen a little) or rope (the line follows only when the pen pulls it,
# like a string); strength 1 to 100.
paint_smooth = false
paint_smooth_style = smooth
paint_smooth_strength = 40
# Draw the rest of the line to the pen's tip when it lifts.
paint_smooth_finish = true
# Show where the line is being pulled from while drawing.
paint_smooth_guide = true
# Smooth mouse strokes too, not only the pen's.
paint_smooth_mouse = false
# Shell mode: drag a window to a screen edge or corner to snap it.
snap_drag = true
# Snapped windows glide into place, and the snap preview and layouts ease in
# and out. Off (or Windows' Animation effects off), they jump.
snap_animation = true
# Pop-ups that look like the notch's (the snap layouts under a maximise
# button, notifications, the desktop switch) grow out of their edge as the
# notch does, and shrink back into it. Off (or Windows' Animation effects
# off), they're simply there.
popup_animation = true
# Task View (Win+Tab): the windows fly out of their places into their cards
# as it opens, and back as it closes, over a dim behind it. Off (or
# Windows' Animation effects off), it just fades in.
task_view_animation = true
# Auto ducker: while one app is making sound (Discord, with friends talking),
# turn the others down, and bring them back a moment after it stops.
ducker = false
# The app that does it: its name as in Task Manager's Details tab, no .exe.
# Several can be listed, separated by commas.
ducker_trigger = Discord
# The apps that are turned down. Empty: every other app.
ducker_targets =
# What they're turned down to, as a share of their own volume (0 to 1).
ducker_level = 0.25
# How long after it stops they come back, in milliseconds.
ducker_release = 1500
# How long it has to make sound before they go down, in milliseconds: shorter
# sounds (a click, a laugh, one word on an open mic) are let go.
ducker_attack = 1000
# How loud it has to be to count as making sound, in dB (-60 hears a whisper,
# -10 only loud sound).
ducker_threshold = -34
# While music or a focus timer plays, show it on the closed notch: the notch
# style grows with album art / the timer, the lip lights a coloured line.
live_activity = true
# Moving bars beside the album art when the notch grows for music, and on the
# open notch's Media tab.
visualizer = true
# Lip style (or a notch on a side edge): the lit line pulses with the music
# instead of staying still. Needs live_activity.
lip_visualizer = true
# Bars that move with the music on the taskbar's music widget and the widgets
# panel's music card.
widget_visualizer = true
# Show volume / brightness changes in the notch.
volume_osd = true
brightness_osd = true
# Show plugging the charger in or out in the notch (laptops).
charge_osd = true
# Hide the built-in Windows 11 volume/brightness flyout while the notch runs.
hide_windows_flyout = true
# Scroll over the closed notch to change volume.
scroll_volume = true
# The notch's Controls also list each app playing sound, with its own
# volume, and the output device to pick.
controls_mixer = true
# Say so in the notch when a USB device is plugged in: known (flight
# controllers, radios, headsets, phones and the ones in devices.txt), all
# (any device) or off. Clicking the pop-up opens what the device goes with.
usb_popups = known
# ...and when one is unplugged.
usb_unplug = true
# Without Explorer as the shell, Cascade's own AutoPlay box when a USB drive,
# memory card or disc is plugged in (open it, import photos, play, eject).
# Windows' AutoPlay settings are followed.
autoplay = true
expand_delay_ms = 120
collapse_delay_ms = 300
# Resting size of the classic notch in pixels at 100% scaling, and an overall
# size multiplier for the notch.
idle_width = 180
idle_height = 28
scale = 1.0
# Controls tab: the second row of quick toggles (VPN, Project, Access).
quick_more = false

# ---- Dock ----
dock = true
# Which edge of the screen the taskbar sits on: bottom, top, left or right.
taskbar_edge = bottom
# Slide the dock away until the mouse touches its edge of the screen.
dock_autohide = false
# A top bar around the notch: two glass pills either side of it (the app in
# front on the left; the tray, status icons and clock on the right), shaped
# like the taskbar. With the taskbar at the top they're one row with it.
top_bar = false
# Slide the top bar away until the mouse touches the top of the screen.
top_bar_autohide = false
# Hide the Windows taskbar while the dock is on (restored when Cascade quits).
hide_taskbar = true
# floating = rounded islands, full = one bar across the screen.
taskbar_style = full
# With the floating style: turn into a full-width bar while a window is
# maximised on that screen, and back to floating islands when none is.
taskbar_auto_full = false
# center or left
taskbar_align = center
# with_apps = Start sits with the apps (centre or left, as above), left = Start alone on its own island at the far left.
taskbar_start = with_apps
# Gap between the taskbar and the screen edges (0 = flush like Windows).
taskbar_gap = 6
# Gap from the taskbar's edge to its buttons, the same on all four sides.
taskbar_pad = 6
# Space between an icon and the edge of its hover highlight. The taskbar's
# height is the icon, twice this and twice taskbar_pad added up.
taskbar_tile = 6
# round, small or square
taskbar_corners = round
# Blur what's behind the taskbar, Start menu, panels and the notch's lip (the
# kind of blur comes from the theme; the acrylic theme's lip is always blurred).
acrylic = true
# Tint strength over the blur (0 = clear glass, 1 = solid). Also used by the
# panels and the notch's lip (at least 0.5 there in the acrylic theme).
taskbar_opacity = 0.55
show_search = true
show_status = true
# What clicking network / volume / battery does: notch (the notch's Controls)
# or windows (Windows' quick settings).
status_click = notch
# Show the charge level as a number next to the battery icon (laptops).
battery_percent = false
show_clock = true
# Seconds on the notch's clock (the format is Windows' own long time).
clock_seconds = false
# App icons in the notification area (as set in Windows' taskbar settings).
tray_icons = true
dock_icon_size = 24
# Grow icons under the cursor (0 = off).
dock_magnify = 0
# Rest the pointer on a window's preview to see only that window (the others
# turn to glass), as Windows' taskbar does.
taskbar_peek = true
# Other screens: all = a taskbar on every screen, main = only the main one.
taskbar_screens = all
# Which windows each screen's taskbar shows: all, or screen (only the ones on
# that screen; pinned apps show everywhere).
taskbar_screen_apps = all
# The clock on the other screens' taskbars.
taskbar_screen_clock = true
# The search box on the other screens' taskbars.
taskbar_screen_search = true
# Other screens' taskbars show only what's running there, not the pinned apps.
taskbar_screen_running = false
# The edge the other screens' taskbars sit on: same (as the main one's,
# taskbar_edge), bottom, top, left or right.
taskbar_screen_edge = same

# ---- Screens ----
# Keep the pointer's height true when it crosses between screens of different
# sizes (like LittleBigMouse).
mouse_match = false
# How the screens are lined up: auto (read from the Windows arrangement), top,
# middle or bottom.
mouse_align = auto
# Diagonal sizes in inches, left to right (e.g. 27,24). Empty = read from the screens.
screen_inches =
# Work in progress: while a window is dragged across screens of different
# sizes, show its two halves at the same real size. Needs shell mode and snap_drag.
drag_match = false
# Shell mode's wallpaper as one picture across every screen, at the same real
# size on each and carrying on from one to the next.
wallpaper_match = false

# ---- Desktop icons (shell mode) ----
# Keep them in columns by themselves, with no gaps. Off, they stay where you
# drag them.
desktop_auto_arrange = false
# An icon you drag goes to the nearest place on a grid. Off, exactly where you
# let it go.
desktop_align_grid = true

# ---- Alt+Tab ----
# Cascade's own window switcher (live previews, same theme) instead of Windows'.
alt_tab = true
# How it looks: cards (live previews), large (bigger previews), icons (big app
# icons, the window's title under them) or list (icons and titles in a column).
alt_tab_style = cards

# ---- Widgets ----
# Widgets on the taskbar, left to right on each side. Any of: weather, music,
# cpu, ram, gpu, net, desktops (a dot per virtual desktop, shown with more
# than one) or widgets (the button that opens the panel). Put a name in
# either list, or leave it out of both to hide it. Click one to open the panel.
taskbar_left = weather
taskbar_right = music,cpu,ram,desktops,widgets
# The panel's cards, in order (remove one to hide it): notifications, media, system, weather, calendar,
# phone (your Android phone's notifications through Phone Link, and a way into it), timer (the focus
# timer and a quick countdown), clocks (world clocks), storage (your drives), recycle (the Recycle
# Bin), and files (the newest in Downloads and Screenshots). Packages can add more (sticky notes, say).
# Cards left out read nothing at all.
widgets_panel = media,system,weather,calendar
# Each card's size and corners, set in the panel's edit mode (card:scale:shape).
widgets_style =
# Windows' notifications as a card at the top of the panel (also opened by the clock).
widgets_notifications = true
# 1 to 4 columns of cards (dragged in the panel's edit mode, by its free corner).
widgets_columns = 1
# How tall the panel may be (pixels at 100% scale; 0 = as tall as its cards,
# up to the screen). Taller cards than that scroll.
widgets_height = 0
# The taskbar's desktops widget: dots, or numbers (one box per desktop).
desktops_style = dots
# Graphics cards: which to show (all, or 1, 2... for one of them), on the taskbar
# and in the panel.
gpu_cards = all
# The GPU widget on the taskbar: the temperature over each card's figure, what
# the figure is (load, memory or power) and its label (number or name).
gpu_temp = true
gpu_value = load
gpu_label = number
# Seconds between system stats readings (only taken while one is on screen).
stats_seconds = 2
# The World clocks card's places, up to 6: city names (London, New York,
# Tokyo...) or a name and a Windows time zone (Work=Tokyo Standard Time).
world_clocks = London,New York,Tokyo
# Widgets working together (each off unless turned on): a calendar event
# starting pauses the music, or pauses the focus timer; starting a focus
# session plays the music and its break pauses it.
link_meeting_music = false
link_meeting_focus = false
link_focus_music = false

# ---- Launcher ----
# Start button on the dock that opens Cascade's app launcher.
launcher = true
# Open the launcher with a lone Win key press (Win+E etc. still work).
launcher_win_key = true
# ---- Shortcuts ----
# Cascade's own, themed versions of Windows' shortcut menus, in place of
# Windows' (the key does nothing different when turned off). Win+X's quick
# links menu has no switch: it's always Cascade's.
# Win+N: the widgets panel with your notifications and the calendar (needs
# Cascade's taskbar).
shortcut_win_n = true
# Win+A: the notch's Controls instead of Windows' quick settings.
shortcut_win_a = false
# Win+V: your clipboard history (Windows' own) by the text cursor.
shortcut_win_v = true
# Win+Tab: Task View, the windows of this desktop and your virtual desktops.
shortcut_win_tab = true
# Win+R: Cascade's own Run box in place of Windows' (folders open in Files).
run_box = true
# Your desktops pop out of the notch for a moment as you switch
# between them (Ctrl+Win+Left/Right), the one you're on lit.
desktop_osd = true
# Where the Start menu opens: auto (follows the taskbar), center or left.
start_position = auto
start_height = 620
# Columns and rows of pinned apps.
start_columns = 4
start_pinned_rows = 3
start_show_sidebar = true
# Shrink the sidebar to a slim icon rail (the button at its top opens it).
start_sidebar_compact = true
start_show_recent = true
# Show the Pinned apps grid, and the account button at the top of the sidebar.
start_show_pinned = true
# Instant file search: Start finds any file on the PC's NTFS drives as you
# type, from the drives' own file tables (asks for permission once).
file_index = false
# Layered surfaces (trial): Cascade's apps (Files, Disk viewer, Calculator, Notepad,
# Paint, Settings and the rest) give their parts depth with their own tones (title
# bar, side and status bars, content, toolbars). Off: flat colours.
app_layers = true
# Where folders open: cascade (Cascade's Files) or explorer (File Explorer).
file_manager = cascade
# Pictures open in: auto (Cascade's viewer in shell mode, where Photos can't
# open; your usual app otherwise), cascade, or windows.
photo_viewer = auto
start_show_profile = true
# Where Tools save what they make (empty: Downloads, in Cascade Tools). Each run
# gets its own folder inside it.
tools_output_dir =
# The picture on Start's account button (empty: the Windows account's picture).
profile_picture =
# Show the Cascade (settings) button above Power.
start_show_cascade = true
# Sidebar shortcuts (each can be turned off).
start_place_settings = true
start_place_explorer = true
start_place_downloads = true
start_place_documents = true
start_place_pictures = true
start_place_music = true
start_place_videos = true
start_place_network = true
start_show_all_apps = true
# Start's Tools page (its button at the top of Start, or Tab): picture, text,
# developer, PDF, audio, video and PC tools. And tools in Start's search.
start_show_tools = true
start_search_tools = true
# Start's search also finds files and folders (and the files you opened lately).
start_search_files = true
start_search_recent = true
# Where Start's tools sit: button (the Tools button at the top, the full page
# behind it) or column (a Tools section in the left column, with Pinned and
# Recent; Tab still opens the full page).
start_tools_place = button
# The order of the left column's sections, top to bottom: pinned, recent, tools.
start_order = pinned,recent,tools
# Typing in Start also answers sums (12*4), converts units (10 km to mi),
# finds commands (lock, restart, bluetooth) and offers a web search with
# google, bing, duckduckgo or none.
start_web_search = google
# Tint over the blur behind the Start menu (0 = clear glass, 1 = solid).
start_opacity = 0.55
# A small helper with admin rights, so the Win key works over apps run as
# administrator (Task Manager). Turn on in Settings: asks for permission once.
admin_helper = false

# ---- Focus timer ----
focus_minutes = 25
break_minutes = 5

# ---- Calendar ----
# Your calendar's private iCal (.ics) link, for its events in the notch: the
# Calendar tab's agenda and dots, and a countdown on the closed notch before
# each event. Google Calendar: Settings > your calendar > Secret address in
# iCal format. Outlook: Settings > Calendar > Shared calendars > Publish.
calendar_url =
# Minutes before an event that the countdown starts (0 = none).
calendar_soon = 10

# ---- Weather (Open-Meteo, no account needed) ----
weather = true
# Empty = detect from your IP. Or a city name (\"Town, Country\" to pick
# between places with the same name), or \"lat,lon\".
weather_location =
fahrenheit = false
# What clicking the weather does: panel (Cascade's widgets panel), google, bing,
# custom (weather_url) or none.
weather_click = panel
# Used when weather_click = custom. {q} becomes e.g. \"weather Sydney\".
weather_url =

# ---- Game clips ----
# Keeps the last moments of a game in memory while you play, and saves them
# as a clip when you press clips_key (or click the notch). Off: nothing of it
# runs. Uses the graphics card's own video encoder. This is the Clips
# package's own switch (Settings > Cascade > Features): off, it's as good as
# uninstalled.
clips = false
# Clipping, inside the Clips package: off, nothing records (no clip keys, no
# background recording), but Clips, your clips and the screenshot key stay.
clips_capture = true
# background: the last clips_seconds are always kept, ready to save; manual:
# only recordings started with clips_record_key.
clips_mode = background
# Shortcuts, while a game is in front: save a clip, start (and stop) a
# recording, and add a bookmark to the timeline.
clips_key = Alt+F10
clips_record_key = Alt+F9
clips_mark_key = Alt+F11
# Records the window in front from now on, game or not (and adds it to
# clips_games, so it's found next time).
clips_this_key = Alt+F12
# Saves a screenshot of the game (or, with nothing recording, of the window in
# front) in the clips folder's Screenshots, and (clips_shot_copy) puts it on
# the clipboard too.
clips_shot_key = Alt+F8
clips_shot_copy = true
# What's recorded: games (found ones and clips_games), fullscreen (those, and
# any app that fills its screen) or everything (the main screen, all the time,
# the desktop included).
clips_target = games
# With two games open: front records the one in front (the other is put on
# hold), first stays on the game already recording until it closes.
clips_two_games = front
# Seconds the replay keeps (5 to 1800).
clips_seconds = 60
# auto: the memory is sized from the clip length and the quality; manual: at
# most clips_ram_mb (MB).
clips_limits = auto
clips_ram_mb = 1024
# In the background, also keep the whole session on disk (as Steam does), to
# go back to in Clips: clips_timeline_seconds (300 to 86400) of it, however
# much disk that takes (the oldest minutes go sooner only if the drive gets
# nearly full).
clips_timeline = true
clips_timeline_seconds = 3600
# Highlights: your kills, deaths and rounds won are marked on the timeline (and
# in clips), for games that say when they happen. Only Counter-Strike 2 for now:
# a small file in its cfg folder asks it to tell Cascade, from its next start.
clips_highlights = false
# The picture: low, balanced, high or ultra; custom uses clips_quality,
# clips_fps and clips_resolution below.
clips_preset = balanced
# small, balanced, high or ultra.
clips_quality = balanced
# hevc, h264 or av1 (the next one down if the graphics card can't).
clips_codec = hevc
# 30, 60 or 120.
clips_fps = 60
# game (the game's own size), 1440, 1080 or 720.
clips_resolution = game
# all: every app that plays sound is a track of its own (you pick later which
# to keep); game_mic: only the game and the microphone; picked: only the apps
# in clips_audio_include. clips_audio_exclude is never recorded.
clips_audio = all
clips_audio_include =
clips_audio_exclude =
clips_mic = false
# Which microphone, by its Windows device id (pick it in Clips' settings).
# Empty: the default one.
clips_mic_device =
# How loud the microphone is in clips, in percent (25 to 400).
clips_mic_gain = 100
# Short sounds for what clips do (saved, recording started or stopped,
# bookmark, problem), as loud as clips_cue_volume (0 to 100). They aren't
# recorded into clips.
clips_cues = true
clips_cue_volume = 60
# Games installed by Steam, Epic, GOG, EA, Ubisoft and Battle.net count as games.
clips_launchers = true
# More programs to treat as games, and programs never to record (exe names).
clips_games =
clips_blocked =
# Where clips go. Empty: Videos\\Cascade Clips.
clips_folder =
# Notch pop-ups: all, clips (clips and problems only) or none.
clips_popups = all
clips_cursor = false
# Clips' Share > Export keeps its size limit here (clips_export_mb, in MB, 0
# for none) and whether the export goes on the clipboard (clips_export_copy).
# What its gallery shows is kept in clips_show (both,
# clips or screenshots), what they're grouped by in clips_group (none, game or time),
# and their order in clips_sort (newest, oldest, name or largest). clips_eye is the eye
# shown of a VR screenshot that has both (right or left), clips_highlights_shown
# whether highlights are shown on the timeline (true or false), and clips_size how big
# its cards are (small, medium, large or huge).

# ---- Updates ----
# Check GitHub for a newer build every few hours (right-click > Update to install).
update_check = true
# Which builds to update to: empty for the default branch's releases, or a
# branch's name for its newest build (Settings > Cascade > Updates > Update from).
update_branch =
# Only needed while the GitHub repo is private: a fine-grained token with
# read-only \"Contents\" access to CornyBirdy/Cascade.
github_token =

# ---- General ----
# How much of the PC Cascade gets, so the taskbar never lags: high (the
# default), above_normal or normal.
priority = high
# Frame-rate cap while animating (also capped to your refresh rate).
max_fps = 144
# Write each surface's render time and frame rate to cascade.log about once a
# second while something animates (for measuring; costs nothing when off).
perf_log = false
";

/// What the tablet's 12 buttons do to start with: undo, redo, brush,
/// eraser, smaller and bigger brush, zoom in and out, pan (held), save,
/// and Shift and Alt held.
pub const TABLET_KEYS: [&str; 12] =
    ["ctrl+z", "ctrl+y", "b", "e", "[", "]", "ctrl+plus", "ctrl+minus", "space", "ctrl+s", "shift", "alt"];

/// Which of the tablet's buttons `key` (`tablet_key1`...`tablet_key12`) is.
pub fn tablet_key_index(key: &str) -> Option<usize> {
    let n: usize = key.strip_prefix("tablet_key")?.parse().ok()?;
    (1..=12).contains(&n).then(|| n - 1)
}

#[derive(Clone, Debug)]
pub struct Config {
    pub theme: String,
    pub accent: String,
    pub accent_glass: bool,
    pub theme_edge: f32,
    pub refraction: bool,
    pub notch: bool,
    pub notch_style: String,
    pub lip_width: f32,
    pub lip_height: f32,
    pub notch_edge: String,
    pub notch_position: f32,
    pub hide_in_fullscreen: bool,
    pub notch_fullscreen: bool,
    pub battery_saver: bool,
    pub super_drag: bool,
    pub annotate: bool,
    pub annotate_key: String,
    pub annotate_colour: String,
    /// The master switch over every animation (minimise, snap, menus, wobbly windows).
    pub animations: bool,
    pub min_animation: bool,
    /// How windows go into their taskbar button: `windows` or `mac` (the genie).
    pub min_style: String,
    pub cursor_style: String,
    pub cursor_colour: String,
    pub cursor_custom: String,
    pub cursor_finish: String,
    pub cursor_edge: String,
    pub cursor_pack: String,
    /// How they come back out of it: `windows` or `mac`.
    pub restore_style: String,
    pub menu_animation: bool,
    pub files_animation: bool,
    pub wobbly: bool,
    pub wobbly_strength: f32,
    pub wobbly_friction: f32,
    /// The sign-in animation (see `intro`), its style, and on unlock too.
    pub login_animation: bool,
    pub login_style: String,
    pub login_unlock: bool,
    /// Cascade's lock comes up before Windows locks, with its clock style.
    pub lock_animation: bool,
    pub lock_clock: String,
    /// Windows' lock screen picture: `windows` (left alone) or `wallpaper`.
    pub lock_picture: String,
    pub quickshare: bool,
    pub quickshare_name: String,
    pub quickshare_folder: String,
    pub quickshare_accept: String,
    pub quickshare_menus: bool,
    pub tablet: bool,
    pub tablet_mode: String,
    pub tablet_screen: String,
    pub tablet_left: bool,
    pub tablet_keep_shape: bool,
    pub tablet_firmness: f32,
    pub tablet_tip: f32,
    pub tablet_full: f32,
    pub tablet_lower: String,
    pub tablet_upper: String,
    pub tablet_lower_keys: String,
    pub tablet_upper_keys: String,
    pub tablet_hold_click: bool,
    /// The tablet's 12 buttons (`tablet_key1` to `tablet_key12`).
    pub tablet_keys: Vec<String>,
    /// Paint's pen smoothing (see `apps::penstab`).
    pub paint_smooth: bool,
    pub paint_smooth_style: String,
    pub paint_smooth_strength: f32,
    pub paint_smooth_finish: bool,
    pub paint_smooth_guide: bool,
    pub paint_smooth_mouse: bool,
    pub snap_drag: bool,
    pub snap_animation: bool,
    pub popup_animation: bool,
    pub task_view_animation: bool,
    pub ducker: bool,
    pub ducker_trigger: String,
    pub ducker_targets: String,
    pub ducker_level: f32,
    pub ducker_release: u32,
    pub ducker_attack: u32,
    pub ducker_threshold: f32,
    pub live_activity: bool,
    pub visualizer: bool,
    pub lip_visualizer: bool,
    pub widget_visualizer: bool,
    pub volume_osd: bool,
    pub brightness_osd: bool,
    pub charge_osd: bool,
    pub hide_windows_flyout: bool,
    pub scroll_volume: bool,
    pub controls_mixer: bool,
    pub usb_popups: String,
    pub usb_unplug: bool,
    pub autoplay: bool,
    pub expand_delay_ms: u32,
    pub collapse_delay_ms: u32,
    pub idle_width: f32,
    pub idle_height: f32,
    pub quick_more: bool,
    pub scale: f32,
    pub dock: bool,
    pub dock_autohide: bool,
    pub top_bar: bool,
    pub top_bar_autohide: bool,
    pub hide_taskbar: bool,
    pub dock_icon_size: f32,
    pub dock_magnify: f32,
    pub taskbar_peek: bool,
    pub taskbar_screens: String,
    pub taskbar_screen_apps: String,
    pub taskbar_screen_clock: bool,
    pub taskbar_screen_search: bool,
    pub taskbar_screen_running: bool,
    pub taskbar_auto_full: bool,
    pub taskbar_edge: String,
    pub taskbar_screen_edge: String,
    pub taskbar_style: String,
    pub taskbar_align: String,
    pub taskbar_start: String,
    pub taskbar_gap: f32,
    pub taskbar_pad: f32,
    pub taskbar_tile: f32,
    pub taskbar_corners: String,
    pub acrylic: bool,
    pub taskbar_opacity: f32,
    pub show_search: bool,
    pub show_status: bool,
    pub status_click: String,
    /// Shell mode: how the desktop's icons are ordered (name, size, type or date).
    pub desktop_sort: String,
    /// Shell mode: the desktop's icons in columns by themselves, and dragged ones on a grid.
    pub desktop_auto_arrange: bool,
    pub desktop_align_grid: bool,
    pub battery_percent: bool,
    pub show_clock: bool,
    pub clock_seconds: bool,
    pub tray_icons: bool,
    pub alt_tab: bool,
    pub alt_tab_style: String,
    pub mouse_match: bool,
    pub mouse_align: String,
    pub screen_inches: String,
    pub drag_match: bool,
    pub wallpaper_match: bool,
    pub taskbar_left: String,
    pub taskbar_right: String,
    pub widgets_panel: String,
    pub widgets_style: String,
    pub widgets_columns: u32,
    pub widgets_height: u32,
    pub gpu_cards: String,
    pub gpu_temp: bool,
    pub gpu_value: String,
    pub gpu_label: String,
    pub widgets_notifications: bool,
    pub stats_seconds: u32,
    pub launcher: bool,
    pub launcher_win_key: bool,
    pub shortcut_win_n: bool,
    pub shortcut_win_a: bool,
    pub shortcut_win_v: bool,
    pub shortcut_win_tab: bool,
    pub run_box: bool,
    pub desktop_osd: bool,
    pub desktops_style: String,
    pub admin_helper: bool,
    pub start_position: String,
    pub start_height: f32,
    pub start_columns: u32,
    pub start_pinned_rows: u32,
    pub start_show_sidebar: bool,
    pub start_sidebar_compact: bool,
    pub start_show_recent: bool,
    pub start_show_pinned: bool,
    pub file_index: bool,
    pub app_layers: bool,
    pub file_manager: String,
    pub photo_viewer: String,
    pub start_show_profile: bool,
    pub profile_picture: String,
    pub tools_output_dir: String,
    pub start_show_cascade: bool,
    /// Sidebar shortcuts, in `PLACE_KEYS` order.
    pub start_places: [bool; 8],
    pub start_show_all_apps: bool,
    pub start_show_tools: bool,
    pub start_search_tools: bool,
    pub start_search_files: bool,
    pub start_search_recent: bool,
    /// "button" or "column" (see the comment in DEFAULT).
    pub start_tools_place: String,
    /// The left column's sections, top to bottom ("pinned,recent,tools").
    pub start_order: String,
    pub start_web_search: String,
    pub start_opacity: f32,
    pub focus_minutes: u32,
    pub break_minutes: u32,
    pub calendar_url: String,
    pub calendar_soon: u32,
    pub world_clocks: String,
    pub link_meeting_music: bool,
    pub link_meeting_focus: bool,
    pub link_focus_music: bool,
    pub weather: bool,
    pub weather_location: String,
    pub weather_click: String,
    pub weather_url: String,
    pub fahrenheit: bool,
    pub update_check: bool,
    pub update_branch: String,
    pub github_token: String,
    pub max_fps: u32,
    pub perf_log: bool,
    pub priority: String,
    /// Game clips (`clips`, `clips_*`; see `capture::settings`).
    pub clips: crate::capture::settings::Settings,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: "acrylic".into(),
            accent: "windows".into(),
            accent_glass: false,
            theme_edge: 1.0,
            refraction: true,
            notch: true,
            notch_style: "lip".into(),
            lip_width: 160.0,
            lip_height: 5.0,
            notch_edge: "top".into(),
            notch_position: 0.5,
            hide_in_fullscreen: true,
            notch_fullscreen: false,
            battery_saver: false,
            super_drag: true,
            annotate: false,
            annotate_key: "Alt+Q".into(),
            annotate_colour: "red".into(),
            animations: true,
            min_animation: true,
            min_style: "windows".into(),
            cursor_style: "windows".into(),
            cursor_colour: "dark".into(),
            cursor_custom: "#8764B8".into(),
            cursor_finish: "solid".into(),
            cursor_edge: "normal".into(),
            cursor_pack: String::new(),
            restore_style: "windows".into(),
            menu_animation: true,
            files_animation: true,
            wobbly: false,
            wobbly_strength: 1.0,
            wobbly_friction: 0.35,
            login_animation: true,
            login_style: "rise".into(),
            login_unlock: true,
            lock_animation: true,
            lock_clock: "centre".into(),
            lock_picture: "windows".into(),
            quickshare: true,
            quickshare_name: String::new(),
            quickshare_folder: String::new(),
            quickshare_accept: "ask".into(),
            quickshare_menus: true,
            tablet: true,
            tablet_mode: "ink".into(),
            tablet_screen: "all".into(),
            tablet_left: false,
            tablet_keep_shape: true,
            tablet_firmness: 1.0,
            tablet_tip: 0.04,
            tablet_full: 0.9,
            tablet_lower: "right".into(),
            tablet_upper: "middle".into(),
            tablet_lower_keys: "ctrl+z".into(),
            tablet_upper_keys: "ctrl+y".into(),
            tablet_hold_click: true,
            tablet_keys: TABLET_KEYS.iter().map(|k| k.to_string()).collect(),
            paint_smooth: false,
            paint_smooth_style: "smooth".into(),
            paint_smooth_strength: 40.0,
            paint_smooth_finish: true,
            paint_smooth_guide: true,
            paint_smooth_mouse: false,
            snap_drag: true,
            snap_animation: true,
            popup_animation: true,
            task_view_animation: true,
            ducker: false,
            ducker_trigger: "Discord".into(),
            ducker_targets: String::new(),
            ducker_level: 0.25,
            ducker_release: 1500,
            ducker_attack: 1000,
            ducker_threshold: -34.0,
            live_activity: true,
            visualizer: true,
            lip_visualizer: true,
            widget_visualizer: true,
            volume_osd: true,
            brightness_osd: true,
            charge_osd: true,
            hide_windows_flyout: true,
            scroll_volume: true,
            controls_mixer: true,
            usb_popups: "known".into(),
            usb_unplug: true,
            autoplay: true,
            expand_delay_ms: 120,
            collapse_delay_ms: 300,
            idle_width: 180.0,
            idle_height: 28.0,
            quick_more: false,
            scale: 1.0,
            dock: true,
            dock_autohide: false,
            top_bar: false,
            top_bar_autohide: false,
            hide_taskbar: true,
            dock_icon_size: 24.0,
            dock_magnify: 0.0,
            taskbar_peek: true,
            taskbar_screens: "all".into(),
            taskbar_screen_apps: "all".into(),
            taskbar_screen_clock: true,
            taskbar_screen_search: true,
            taskbar_screen_running: false,
            taskbar_auto_full: false,
            taskbar_edge: "bottom".into(),
            taskbar_screen_edge: "same".into(),
            taskbar_style: "full".into(),
            taskbar_align: "center".into(),
            taskbar_start: "with_apps".into(),
            taskbar_gap: 6.0,
            taskbar_pad: 6.0,
            taskbar_tile: 6.0,
            taskbar_corners: "round".into(),
            acrylic: true,
            taskbar_opacity: 0.55,
            show_search: true,
            show_status: true,
            status_click: "notch".into(),
            desktop_sort: "name".into(),
            desktop_auto_arrange: false,
            desktop_align_grid: true,
            battery_percent: false,
            show_clock: true,
            clock_seconds: false,
            tray_icons: true,
            admin_helper: false,
            start_position: "auto".into(),
            start_height: 620.0,
            start_columns: 4,
            start_pinned_rows: 3,
            start_show_sidebar: true,
            start_sidebar_compact: true,
            start_show_recent: true,
            start_show_pinned: true,
            file_index: false,
            app_layers: true,
            file_manager: "cascade".into(),
            photo_viewer: "auto".into(),
            start_show_profile: true,
            profile_picture: String::new(),
            tools_output_dir: String::new(),
            start_show_cascade: true,
            start_places: [true; 8],
            start_show_all_apps: true,
            start_show_tools: true,
            start_search_tools: true,
            start_search_files: true,
            start_search_recent: true,
            start_tools_place: "button".into(),
            start_order: "pinned,recent,tools".into(),
            start_web_search: "google".into(),
            start_opacity: 0.55,
            alt_tab: true,
            alt_tab_style: "cards".into(),
            mouse_match: false,
            mouse_align: "auto".into(),
            screen_inches: String::new(),
            drag_match: false,
            wallpaper_match: false,
            taskbar_left: "weather".into(),
            taskbar_right: "music,cpu,ram,desktops,widgets".into(),
            widgets_panel: "media,system,weather,calendar".into(),
            widgets_style: String::new(),
            widgets_columns: 1,
            widgets_height: 0,
            gpu_cards: "all".into(),
            gpu_temp: true,
            gpu_value: "load".into(),
            gpu_label: "number".into(),
            widgets_notifications: true,
            stats_seconds: 2,
            launcher: true,
            launcher_win_key: true,
            shortcut_win_n: true,
            shortcut_win_a: false,
            shortcut_win_v: true,
            shortcut_win_tab: true,
            run_box: true,
            desktop_osd: true,
            desktops_style: "dots".into(),
            focus_minutes: 25,
            break_minutes: 5,
            calendar_url: String::new(),
            calendar_soon: 10,
            world_clocks: "London,New York,Tokyo".into(),
            link_meeting_music: false,
            link_meeting_focus: false,
            link_focus_music: false,
            weather: true,
            weather_location: String::new(),
            weather_click: "panel".into(),
            weather_url: String::new(),
            fahrenheit: false,
            update_check: true,
            update_branch: String::new(),
            github_token: String::new(),
            max_fps: 144,
            perf_log: false,
            priority: "high".into(),
            clips: Default::default(),
        }
    }
}

pub fn dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("Cascade")
}

pub fn path() -> PathBuf {
    dir().join("config.ini")
}

/// Config keys of the Start menu's sidebar shortcuts, in `launcher::PLACES` order.
const PLACE_KEYS: [&str; 8] = [
    "start_place_settings",
    "start_place_explorer",
    "start_place_downloads",
    "start_place_documents",
    "start_place_pictures",
    "start_place_music",
    "start_place_videos",
    "start_place_network",
];

fn place_index(key: &str) -> Option<usize> {
    PLACE_KEYS.iter().position(|k| *k == key)
}

fn parse_bool(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// The sections Start's left column can show, in their default order.
pub const START_PARTS: [&str; 3] = ["pinned", "recent", "tools"];

/// `start_order` tidied: known names once each, in the order given, with
/// any left out added at the end in their usual place.
pub fn start_order(v: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for name in v.split(',') {
        let name = name.trim().to_ascii_lowercase();
        if let Some(&p) = START_PARTS.iter().find(|p| **p == name) {
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    for p in START_PARTS {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out.join(",")
}

fn list_has(list: &str, name: &str) -> bool {
    list.split(',').any(|n| n.trim().eq_ignore_ascii_case(name))
}

fn list_without(list: &str, name: &str) -> Vec<String> {
    list.split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case(name))
        .map(String::from)
        .collect()
}

impl Config {
    /// The auto ducker's settings, or None while it's off or has nothing to listen for.
    pub fn ducker_params(&self) -> Option<crate::ducker::Params> {
        self.ducker.then(|| crate::ducker::Params {
            trigger: crate::ducker::parse_list(&self.ducker_trigger),
            targets: crate::ducker::parse_list(&self.ducker_targets),
            level: self.ducker_level,
            release: std::time::Duration::from_millis(self.ducker_release as u64),
            attack: std::time::Duration::from_millis(self.ducker_attack as u64),
            loud: 10f32.powf(self.ducker_threshold / 20.0),
        })
    }

    /// Battery saver (`battery_saver`): while the PC runs on its battery
    /// (`power`: its level, and whether the charger is in), the costly extras
    /// are off. Applied to the loaded settings only; the file is untouched.
    pub fn save_battery(&mut self, power: Option<(u8, bool)>) {
        if self.battery_saver && power.is_some_and(|(_, plugged)| !plugged) {
            self.visualizer = false;
            self.lip_visualizer = false;
            self.widget_visualizer = false;
            self.stats_seconds = self.stats_seconds.max(5);
        }
    }

    /// Whether the taskbar widget `name` is on either side.
    pub fn placed(&self, name: &str) -> bool {
        list_has(&self.taskbar_left, name) || list_has(&self.taskbar_right, name)
    }

    /// "left", "right" or "off".
    pub fn place_of(&self, name: &str) -> &'static str {
        if list_has(&self.taskbar_left, name) {
            "left"
        } else if list_has(&self.taskbar_right, name) {
            "right"
        } else {
            "off"
        }
    }

    /// The two lists with `name` moved to `place` (the end of that side's list).
    pub fn with_place(&self, name: &str, place: &str) -> (String, String) {
        let mut left = list_without(&self.taskbar_left, name);
        let mut right = list_without(&self.taskbar_right, name);
        match place {
            "left" => left.push(name.to_string()),
            "right" => right.push(name.to_string()),
            _ => {}
        }
        (left.join(","), right.join(","))
    }

    /// The key held to draw on the screen (modifiers, key), while that's on.
    pub fn annotate_key(&self) -> Option<(u32, u32)> {
        self.annotate.then(|| crate::capture::keys::parse(&self.annotate_key)).flatten()
    }

    /// The notch rests as a thin lip that pulls it down on hover.
    pub fn lip(&self) -> bool {
        self.notch_style == "lip"
    }

    /// Corner radius (layout px) matching the DWM corner style.
    pub fn corner_radius(&self) -> f32 {
        match self.taskbar_corners.as_str() {
            "square" => 0.0,
            "small" => 4.0,
            _ => 8.0,
        }
    }

    /// The top bar is a bar of its own along the top (the taskbar is on
    /// another edge): its pills hold the clock, tray and status icons, so
    /// the taskbar leaves them out.
    pub fn top_bar_own(&self) -> bool {
        self.top_bar && self.dock && self.taskbar_edge != "top"
    }

    /// The top bar and the taskbar are one row along the top: the taskbar
    /// splits around the notch (apps on the left, status on the right).
    pub fn top_bar_merged(&self) -> bool {
        self.top_bar && self.dock && self.taskbar_edge == "top"
    }

    /// Reads the config, writing the commented default file on first run.
    pub fn load() -> Self {
        let path = path();
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(_) => {
                let _ = std::fs::create_dir_all(dir());
                let _ = std::fs::write(&path, DEFAULT);
                FIRST_RUN.store(true, std::sync::atomic::Ordering::Relaxed);
                DEFAULT.to_string()
            }
        };
        let mut c = Config::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            let b = parse_bool(v);
            let n = v.parse::<f32>().ok();
            let set_b = |slot: &mut bool| {
                if let Some(b) = b {
                    *slot = b;
                }
            };
            let set_u = |slot: &mut u32, lo: f32, hi: f32| {
                if let Some(n) = n {
                    *slot = n.clamp(lo, hi) as u32;
                }
            };
            let set_f = |slot: &mut f32, lo: f32, hi: f32| {
                if let Some(n) = n {
                    *slot = n.clamp(lo, hi);
                }
            };
            match k {
                "theme" if crate::theme::is_known(v) => c.theme = v.into(),
                "accent" if v == "windows" || crate::theme::parse_accent(v).is_some() => c.accent = v.into(),
                "accent_glass" => set_b(&mut c.accent_glass),
                "theme_edge" => set_f(&mut c.theme_edge, 0.0, 2.0),
                "refraction" => set_b(&mut c.refraction),
                "notch" => set_b(&mut c.notch),
                "notch_style" if matches!(v, "lip" | "notch") => c.notch_style = v.into(),
                "lip_width" => set_f(&mut c.lip_width, 40.0, 400.0),
                "lip_height" => set_f(&mut c.lip_height, 2.0, 16.0),
                "notch_edge" if matches!(v, "top" | "bottom" | "left" | "right") => c.notch_edge = v.into(),
                "notch_position" => set_f(&mut c.notch_position, 0.0, 1.0),
                "hide_in_fullscreen" => set_b(&mut c.hide_in_fullscreen),
                "notch_fullscreen" => set_b(&mut c.notch_fullscreen),
                "battery_saver" => set_b(&mut c.battery_saver),
                "super_drag" => set_b(&mut c.super_drag),
                "annotate" => set_b(&mut c.annotate),
                "annotate_key" => c.annotate_key = v.trim().to_string(),
                "annotate_colour" => c.annotate_colour = v.trim().to_lowercase(),
                "animations" => set_b(&mut c.animations),
                "min_animation" => set_b(&mut c.min_animation),
                "cursor_style" if matches!(v, "windows" | "pack") || crate::cursors::draw::Shape::parse(v).is_some() => {
                    c.cursor_style = v.into()
                }
                "cursor_colour" if matches!(v, "dark" | "light" | "accent" | "custom") => c.cursor_colour = v.into(),
                "cursor_custom" if crate::theme::parse_accent(v).is_some() => c.cursor_custom = v.into(),
                "cursor_finish" if crate::cursors::draw::Finish::parse(v).is_some() => c.cursor_finish = v.into(),
                "cursor_edge" if matches!(v, "thin" | "normal" | "thick") => c.cursor_edge = v.into(),
                "cursor_pack" => c.cursor_pack = v.into(),
                "min_style" if matches!(v, "windows" | "mac") => c.min_style = v.into(),
                "restore_style" if matches!(v, "windows" | "mac") => c.restore_style = v.into(),
                "menu_animation" => set_b(&mut c.menu_animation),
                "files_animation" => set_b(&mut c.files_animation),
                "wobbly" => set_b(&mut c.wobbly),
                "wobbly_strength" => set_f(&mut c.wobbly_strength, 0.3, 2.0),
                "wobbly_friction" => set_f(&mut c.wobbly_friction, 0.1, 1.0),
                "login_animation" => set_b(&mut c.login_animation),
                "login_style" if crate::intromath::Style::parse(v).name() == v => c.login_style = v.into(),
                "login_unlock" => set_b(&mut c.login_unlock),
                "lock_animation" => set_b(&mut c.lock_animation),
                "lock_clock" if crate::intromath::Clock::parse(v).name() == v => c.lock_clock = v.into(),
                "lock_picture" if matches!(v, "windows" | "wallpaper") => c.lock_picture = v.into(),
                "quickshare" => set_b(&mut c.quickshare),
                "quickshare_name" => c.quickshare_name = v.trim().to_string(),
                "quickshare_folder" => c.quickshare_folder = v.trim().to_string(),
                "quickshare_accept" if matches!(v, "ask" | "auto") => c.quickshare_accept = v.into(),
                "quickshare_menus" => set_b(&mut c.quickshare_menus),
                "tablet" => set_b(&mut c.tablet),
                "tablet_mode" if matches!(v, "ink" | "mouse") => c.tablet_mode = v.into(),
                "tablet_screen" if matches!(v, "all" | "main") => c.tablet_screen = v.into(),
                "tablet_left" => set_b(&mut c.tablet_left),
                "tablet_keep_shape" => set_b(&mut c.tablet_keep_shape),
                "tablet_firmness" => set_f(&mut c.tablet_firmness, 0.3, 3.0),
                "tablet_tip" => set_f(&mut c.tablet_tip, 0.0, 0.3),
                "tablet_full" => set_f(&mut c.tablet_full, 0.4, 1.0),
                "tablet_lower" if matches!(v, "right" | "middle" | "eraser" | "none" | "keys") => {
                    c.tablet_lower = v.into()
                }
                "tablet_upper" if matches!(v, "right" | "middle" | "eraser" | "none" | "keys") => {
                    c.tablet_upper = v.into()
                }
                "tablet_lower_keys" => c.tablet_lower_keys = v.trim().to_string(),
                "tablet_upper_keys" => c.tablet_upper_keys = v.trim().to_string(),
                "tablet_hold_click" => set_b(&mut c.tablet_hold_click),
                k if tablet_key_index(k).is_some() => {
                    if let Some(i) = tablet_key_index(k) {
                        c.tablet_keys[i] = v.trim().to_string();
                    }
                }
                "paint_smooth" => set_b(&mut c.paint_smooth),
                "paint_smooth_style" if matches!(v, "smooth" | "rope") => c.paint_smooth_style = v.into(),
                "paint_smooth_strength" => set_f(&mut c.paint_smooth_strength, 1.0, 100.0),
                "paint_smooth_finish" => set_b(&mut c.paint_smooth_finish),
                "paint_smooth_guide" => set_b(&mut c.paint_smooth_guide),
                "paint_smooth_mouse" => set_b(&mut c.paint_smooth_mouse),
                "snap_drag" => set_b(&mut c.snap_drag),
                "snap_animation" => set_b(&mut c.snap_animation),
                "popup_animation" => set_b(&mut c.popup_animation),
                "task_view_animation" => set_b(&mut c.task_view_animation),
                "ducker" => set_b(&mut c.ducker),
                "ducker_trigger" => c.ducker_trigger = v.trim_matches('"').to_string(),
                "ducker_targets" => c.ducker_targets = v.trim_matches('"').to_string(),
                "ducker_level" => set_f(&mut c.ducker_level, 0.0, 1.0),
                "ducker_release" => set_u(&mut c.ducker_release, 200.0, 10000.0),
                "ducker_attack" => set_u(&mut c.ducker_attack, 100.0, 3000.0),
                "ducker_threshold" => set_f(&mut c.ducker_threshold, -60.0, -6.0),
                "live_activity" => set_b(&mut c.live_activity),
                "visualizer" => set_b(&mut c.visualizer),
                "lip_visualizer" => set_b(&mut c.lip_visualizer),
                "widget_visualizer" => set_b(&mut c.widget_visualizer),
                "volume_osd" => set_b(&mut c.volume_osd),
                "brightness_osd" => set_b(&mut c.brightness_osd),
                "charge_osd" => set_b(&mut c.charge_osd),
                "hide_windows_flyout" => set_b(&mut c.hide_windows_flyout),
                "scroll_volume" => set_b(&mut c.scroll_volume),
                "controls_mixer" => set_b(&mut c.controls_mixer),
                "usb_popups" if matches!(v, "known" | "all" | "off") => c.usb_popups = v.into(),
                "usb_unplug" => set_b(&mut c.usb_unplug),
                "autoplay" => set_b(&mut c.autoplay),
                "expand_delay_ms" => set_u(&mut c.expand_delay_ms, 0.0, 5000.0),
                "collapse_delay_ms" => set_u(&mut c.collapse_delay_ms, 0.0, 5000.0),
                "idle_width" => set_f(&mut c.idle_width, 60.0, 400.0),
                "idle_height" => set_f(&mut c.idle_height, 12.0, 60.0),
                "quick_more" => set_b(&mut c.quick_more),
                "scale" => set_f(&mut c.scale, 0.5, 3.0),
                "dock" => set_b(&mut c.dock),
                "dock_autohide" => set_b(&mut c.dock_autohide),
                "top_bar" => set_b(&mut c.top_bar),
                "top_bar_autohide" => set_b(&mut c.top_bar_autohide),
                "hide_taskbar" => set_b(&mut c.hide_taskbar),
                "dock_icon_size" => set_f(&mut c.dock_icon_size, 16.0, 48.0),
                "dock_magnify" => set_f(&mut c.dock_magnify, 0.0, 1.0),
                "taskbar_peek" => set_b(&mut c.taskbar_peek),
                "taskbar_screens" if matches!(v, "all" | "main") => c.taskbar_screens = v.into(),
                "taskbar_screen_apps" if matches!(v, "all" | "screen") => c.taskbar_screen_apps = v.into(),
                "taskbar_screen_clock" => set_b(&mut c.taskbar_screen_clock),
                "taskbar_screen_search" => set_b(&mut c.taskbar_screen_search),
                "taskbar_screen_running" => set_b(&mut c.taskbar_screen_running),
                "taskbar_auto_full" => set_b(&mut c.taskbar_auto_full),
                "taskbar_edge" if matches!(v, "bottom" | "top" | "left" | "right") => c.taskbar_edge = v.into(),
                "taskbar_screen_edge" if matches!(v, "same" | "bottom" | "top" | "left" | "right") => {
                    c.taskbar_screen_edge = v.into()
                }
                "taskbar_style" if matches!(v, "full" | "floating") => c.taskbar_style = v.into(),
                "taskbar_align" if matches!(v, "center" | "left") => c.taskbar_align = v.into(),
                "taskbar_start" if matches!(v, "with_apps" | "left") => c.taskbar_start = v.into(),
                // An earlier build offered the far right; the far left replaced it.
                "taskbar_start" if v == "right" => c.taskbar_start = "left".into(),
                "taskbar_gap" => set_f(&mut c.taskbar_gap, 0.0, 32.0),
                "taskbar_pad" => set_f(&mut c.taskbar_pad, 0.0, 24.0),
                "taskbar_tile" => set_f(&mut c.taskbar_tile, 0.0, 16.0),
                "tray_icons" => set_b(&mut c.tray_icons),
                "admin_helper" => set_b(&mut c.admin_helper),
                "start_position" if matches!(v, "auto" | "center" | "left") => c.start_position = v.into(),
                "start_height" => set_f(&mut c.start_height, 500.0, 800.0),
                "start_columns" => set_u(&mut c.start_columns, 3.0, 6.0),
                "start_pinned_rows" => set_u(&mut c.start_pinned_rows, 1.0, 4.0),
                "start_show_sidebar" => set_b(&mut c.start_show_sidebar),
                "start_sidebar_compact" => set_b(&mut c.start_sidebar_compact),
                "start_show_recent" => set_b(&mut c.start_show_recent),
                "start_show_pinned" => set_b(&mut c.start_show_pinned),
                "file_index" => set_b(&mut c.file_index),
                "app_layers" | "files_layers" => set_b(&mut c.app_layers),
                "file_manager" if matches!(v, "cascade" | "explorer") => c.file_manager = v.into(),
                "photo_viewer" if matches!(v, "auto" | "cascade" | "windows") => c.photo_viewer = v.into(),
                "start_show_profile" => set_b(&mut c.start_show_profile),
                "profile_picture" => c.profile_picture = v.to_string(),
                "tools_output_dir" => c.tools_output_dir = v.trim().trim_matches('"').to_string(),
                "start_show_cascade" => set_b(&mut c.start_show_cascade),
                _ if place_index(k).is_some() => {
                    if let (Some(i), Some(on)) = (place_index(k), parse_bool(v)) {
                        c.start_places[i] = on;
                    }
                }
                "start_show_all_apps" => set_b(&mut c.start_show_all_apps),
                "start_show_tools" => set_b(&mut c.start_show_tools),
                "start_search_tools" => set_b(&mut c.start_search_tools),
                "start_search_files" => set_b(&mut c.start_search_files),
                "start_search_recent" => set_b(&mut c.start_search_recent),
                "start_tools_place" if matches!(v, "button" | "column") => c.start_tools_place = v.into(),
                "start_order" => c.start_order = start_order(v),
                "start_web_search" if matches!(v, "google" | "bing" | "duckduckgo" | "none") => {
                    c.start_web_search = v.into()
                }
                "start_opacity" => set_f(&mut c.start_opacity, 0.0, 1.0),
                "taskbar_corners" if matches!(v, "round" | "small" | "square") => c.taskbar_corners = v.into(),
                "acrylic" => set_b(&mut c.acrylic),
                "taskbar_opacity" => set_f(&mut c.taskbar_opacity, 0.0, 1.0),
                "show_search" => set_b(&mut c.show_search),
                "show_status" => set_b(&mut c.show_status),
                "status_click" if matches!(v, "notch" | "windows") => c.status_click = v.into(),
                "desktop_sort" if matches!(v, "name" | "size" | "type" | "date") => c.desktop_sort = v.into(),
                "desktop_auto_arrange" => set_b(&mut c.desktop_auto_arrange),
                "desktop_align_grid" => set_b(&mut c.desktop_align_grid),
                "battery_percent" => set_b(&mut c.battery_percent),
                "show_clock" => set_b(&mut c.show_clock),
                "clock_seconds" => set_b(&mut c.clock_seconds),
                "alt_tab" => set_b(&mut c.alt_tab),
                "alt_tab_style" if matches!(v, "cards" | "large" | "icons" | "list") => c.alt_tab_style = v.into(),
                "mouse_match" => set_b(&mut c.mouse_match),
                "mouse_align" if matches!(v, "auto" | "top" | "middle" | "bottom") => c.mouse_align = v.into(),
                "drag_match" => set_b(&mut c.drag_match),
                "wallpaper_match" => set_b(&mut c.wallpaper_match),
                "screen_inches" => c.screen_inches = v.trim_matches('"').to_string(),
                "taskbar_left" => c.taskbar_left = v.trim_matches('"').to_string(),
                "taskbar_right" => c.taskbar_right = v.trim_matches('"').to_string(),
                "widgets_panel" => c.widgets_panel = v.trim_matches('"').to_string(),
                "widgets_style" => c.widgets_style = v.trim_matches('"').to_string(),
                "widgets_columns" => set_u(&mut c.widgets_columns, 1.0, 4.0),
                "widgets_height" => set_u(&mut c.widgets_height, 0.0, 4000.0),
                "gpu_cards" if v == "all" || matches!(v.parse::<u32>(), Ok(1..=8)) => c.gpu_cards = v.into(),
                "gpu_temp" => set_b(&mut c.gpu_temp),
                "gpu_value" if matches!(v, "load" | "memory" | "power") => c.gpu_value = v.into(),
                "gpu_label" if matches!(v, "number" | "name") => c.gpu_label = v.into(),
                "widgets_notifications" => set_b(&mut c.widgets_notifications),
                "stats_seconds" => set_u(&mut c.stats_seconds, 1.0, 10.0),
                "launcher" => set_b(&mut c.launcher),
                "launcher_win_key" => set_b(&mut c.launcher_win_key),
                "shortcut_win_n" => set_b(&mut c.shortcut_win_n),
                "shortcut_win_a" => set_b(&mut c.shortcut_win_a),
                "shortcut_win_v" => set_b(&mut c.shortcut_win_v),
                "shortcut_win_tab" => set_b(&mut c.shortcut_win_tab),
                "run_box" => set_b(&mut c.run_box),
                "desktop_osd" => set_b(&mut c.desktop_osd),
                "desktops_style" if matches!(v, "dots" | "numbers") => c.desktops_style = v.into(),
                "focus_minutes" => set_u(&mut c.focus_minutes, 1.0, 240.0),
                "break_minutes" => set_u(&mut c.break_minutes, 1.0, 120.0),
                "calendar_url" => c.calendar_url = v.trim_matches('"').to_string(),
                "calendar_soon" => set_u(&mut c.calendar_soon, 0.0, 60.0),
                "world_clocks" => c.world_clocks = v.trim_matches('"').to_string(),
                "link_meeting_music" => set_b(&mut c.link_meeting_music),
                "link_meeting_focus" => set_b(&mut c.link_meeting_focus),
                "link_focus_music" => set_b(&mut c.link_focus_music),
                "weather" => set_b(&mut c.weather),
                "weather_location" => c.weather_location = v.trim_matches('"').to_string(),
                "weather_click" if matches!(v, "panel" | "google" | "bing" | "custom" | "none") => {
                    c.weather_click = v.into()
                }
                "weather_url" => c.weather_url = v.trim_matches('"').to_string(),
                "fahrenheit" => set_b(&mut c.fahrenheit),
                "update_check" => set_b(&mut c.update_check),
                "update_branch" => c.update_branch = v.trim_matches('"').to_string(),
                "github_token" => c.github_token = v.trim_matches('"').to_string(),
                "max_fps" => set_u(&mut c.max_fps, 15.0, 500.0),
                "perf_log" => set_b(&mut c.perf_log),
                "priority" if matches!(v, "high" | "above_normal" | "normal") => c.priority = v.into(),
                k if k == "clips" || k.starts_with("clips_") => c.clips.set(k, v),
                _ => {}
            }
        }
        c
    }

    /// Rewrites one key in the file, keeping comments and other lines.
    pub fn set(key: &str, value: &str) {
        let path = path();
        let text = std::fs::read_to_string(&path).unwrap_or_else(|_| DEFAULT.to_string());
        let mut found = false;
        let mut out: Vec<String> = text
            .lines()
            .map(|line| {
                let is_key = !line.trim_start().starts_with('#')
                    && line.split_once('=').map(|(k, _)| k.trim() == key).unwrap_or(false);
                if is_key {
                    found = true;
                    format!("{key} = {value}")
                } else {
                    line.to_string()
                }
            })
            .collect();
        if !found {
            out.push(format!("{key} = {value}"));
        }
        let _ = std::fs::create_dir_all(dir());
        let _ = std::fs::write(&path, out.join("\r\n") + "\r\n");
    }

    /// A setting's current value as text (what the settings window shows).
    pub fn get(&self, key: &str) -> String {
        let b = |v: bool| v.to_string();
        match key {
            "theme" => self.theme.clone(),
            "accent" => self.accent.clone(),
            "accent_glass" => b(self.accent_glass),
            "refraction" => b(self.refraction),
            "theme_edge" => self.theme_edge.to_string(),
            "notch" => b(self.notch),
            "notch_style" => self.notch_style.clone(),
            "lip_width" => self.lip_width.to_string(),
            "lip_height" => self.lip_height.to_string(),
            "notch_edge" => self.notch_edge.clone(),
            "notch_position" => self.notch_position.to_string(),
            "hide_in_fullscreen" => b(self.hide_in_fullscreen),
            "notch_fullscreen" => b(self.notch_fullscreen),
            "battery_saver" => b(self.battery_saver),
            "super_drag" => b(self.super_drag),
            "annotate" => b(self.annotate),
            "annotate_key" => self.annotate_key.clone(),
            "annotate_colour" => self.annotate_colour.clone(),
            "animations" => b(self.animations),
            "min_animation" => b(self.min_animation),
            "min_style" => self.min_style.clone(),
            "cursor_style" => self.cursor_style.clone(),
            "cursor_colour" => self.cursor_colour.clone(),
            "cursor_custom" => self.cursor_custom.clone(),
            "cursor_finish" => self.cursor_finish.clone(),
            "cursor_edge" => self.cursor_edge.clone(),
            "cursor_pack" => self.cursor_pack.clone(),
            "restore_style" => self.restore_style.clone(),
            "menu_animation" => b(self.menu_animation),
            "files_animation" => b(self.files_animation),
            "wobbly" => b(self.wobbly),
            "wobbly_strength" => self.wobbly_strength.to_string(),
            "wobbly_friction" => self.wobbly_friction.to_string(),
            "login_animation" => b(self.login_animation),
            "login_style" => self.login_style.clone(),
            "login_unlock" => b(self.login_unlock),
            "lock_animation" => b(self.lock_animation),
            "lock_clock" => self.lock_clock.clone(),
            "lock_picture" => self.lock_picture.clone(),
            "quickshare" => b(self.quickshare),
            "quickshare_name" => self.quickshare_name.clone(),
            "quickshare_folder" => self.quickshare_folder.clone(),
            "quickshare_accept" => self.quickshare_accept.clone(),
            "quickshare_menus" => b(self.quickshare_menus),
            "tablet" => b(self.tablet),
            "tablet_mode" => self.tablet_mode.clone(),
            "tablet_screen" => self.tablet_screen.clone(),
            "tablet_left" => b(self.tablet_left),
            "tablet_keep_shape" => b(self.tablet_keep_shape),
            "tablet_firmness" => self.tablet_firmness.to_string(),
            "tablet_tip" => self.tablet_tip.to_string(),
            "tablet_full" => self.tablet_full.to_string(),
            "tablet_lower" => self.tablet_lower.clone(),
            "tablet_upper" => self.tablet_upper.clone(),
            "tablet_lower_keys" => self.tablet_lower_keys.clone(),
            "tablet_upper_keys" => self.tablet_upper_keys.clone(),
            "tablet_hold_click" => b(self.tablet_hold_click),
            k if tablet_key_index(k).is_some() => {
                tablet_key_index(k).map(|i| self.tablet_keys[i].clone()).unwrap_or_default()
            }
            "paint_smooth" => b(self.paint_smooth),
            "paint_smooth_style" => self.paint_smooth_style.clone(),
            "paint_smooth_strength" => self.paint_smooth_strength.to_string(),
            "paint_smooth_finish" => b(self.paint_smooth_finish),
            "paint_smooth_guide" => b(self.paint_smooth_guide),
            "paint_smooth_mouse" => b(self.paint_smooth_mouse),
            "snap_drag" => b(self.snap_drag),
            "snap_animation" => b(self.snap_animation),
            "popup_animation" => b(self.popup_animation),
            "task_view_animation" => b(self.task_view_animation),
            "ducker" => b(self.ducker),
            "ducker_trigger" => self.ducker_trigger.clone(),
            "ducker_targets" => self.ducker_targets.clone(),
            "ducker_level" => self.ducker_level.to_string(),
            "ducker_release" => self.ducker_release.to_string(),
            "ducker_attack" => self.ducker_attack.to_string(),
            "ducker_threshold" => self.ducker_threshold.to_string(),
            "live_activity" => b(self.live_activity),
            "visualizer" => b(self.visualizer),
            "lip_visualizer" => b(self.lip_visualizer),
            "widget_visualizer" => b(self.widget_visualizer),
            "volume_osd" => b(self.volume_osd),
            "brightness_osd" => b(self.brightness_osd),
            "charge_osd" => b(self.charge_osd),
            "hide_windows_flyout" => b(self.hide_windows_flyout),
            "scroll_volume" => b(self.scroll_volume),
            "controls_mixer" => b(self.controls_mixer),
            "usb_popups" => self.usb_popups.clone(),
            "usb_unplug" => b(self.usb_unplug),
            "autoplay" => b(self.autoplay),
            "expand_delay_ms" => self.expand_delay_ms.to_string(),
            "collapse_delay_ms" => self.collapse_delay_ms.to_string(),
            "idle_width" => self.idle_width.to_string(),
            "idle_height" => self.idle_height.to_string(),
            "quick_more" => b(self.quick_more),
            "scale" => self.scale.to_string(),
            "dock" => b(self.dock),
            "dock_autohide" => b(self.dock_autohide),
            "top_bar" => b(self.top_bar),
            "top_bar_autohide" => b(self.top_bar_autohide),
            "hide_taskbar" => b(self.hide_taskbar),
            "dock_icon_size" => self.dock_icon_size.to_string(),
            "dock_magnify" => self.dock_magnify.to_string(),
            "taskbar_peek" => b(self.taskbar_peek),
            "taskbar_screens" => self.taskbar_screens.clone(),
            "taskbar_screen_apps" => self.taskbar_screen_apps.clone(),
            "taskbar_screen_clock" => b(self.taskbar_screen_clock),
            "taskbar_screen_search" => b(self.taskbar_screen_search),
            "taskbar_screen_running" => b(self.taskbar_screen_running),
            "taskbar_auto_full" => b(self.taskbar_auto_full),
            "taskbar_edge" => self.taskbar_edge.clone(),
            "taskbar_screen_edge" => self.taskbar_screen_edge.clone(),
            "taskbar_style" => self.taskbar_style.clone(),
            "taskbar_align" => self.taskbar_align.clone(),
            "taskbar_start" => self.taskbar_start.clone(),
            "taskbar_gap" => self.taskbar_gap.to_string(),
            "taskbar_pad" => self.taskbar_pad.to_string(),
            "taskbar_tile" => self.taskbar_tile.to_string(),
            "tray_icons" => b(self.tray_icons),
            "admin_helper" => b(self.admin_helper),
            "start_position" => self.start_position.clone(),
            "start_height" => self.start_height.to_string(),
            "start_columns" => self.start_columns.to_string(),
            "start_pinned_rows" => self.start_pinned_rows.to_string(),
            "start_show_sidebar" => b(self.start_show_sidebar),
            "start_sidebar_compact" => b(self.start_sidebar_compact),
            "start_show_recent" => b(self.start_show_recent),
            "file_index" => b(self.file_index),
            "app_layers" => b(self.app_layers),
            "file_manager" => self.file_manager.clone(),
            "photo_viewer" => self.photo_viewer.clone(),
            "start_show_pinned" => b(self.start_show_pinned),
            "start_show_profile" => b(self.start_show_profile),
            "profile_picture" => self.profile_picture.clone(),
            "tools_output_dir" => self.tools_output_dir.clone(),
            "start_show_cascade" => b(self.start_show_cascade),
            _ if place_index(key).is_some() => b(self.start_places[place_index(key).unwrap_or(0)]),
            "start_show_all_apps" => b(self.start_show_all_apps),
            "start_show_tools" => b(self.start_show_tools),
            "start_search_tools" => b(self.start_search_tools),
            "start_search_files" => b(self.start_search_files),
            "start_search_recent" => b(self.start_search_recent),
            "start_tools_place" => self.start_tools_place.clone(),
            "start_order" => self.start_order.clone(),
            "start_web_search" => self.start_web_search.clone(),
            "start_opacity" => self.start_opacity.to_string(),
            "taskbar_corners" => self.taskbar_corners.clone(),
            "acrylic" => b(self.acrylic),
            "taskbar_opacity" => self.taskbar_opacity.to_string(),
            "show_search" => b(self.show_search),
            "show_status" => b(self.show_status),
            "status_click" => self.status_click.clone(),
            "desktop_sort" => self.desktop_sort.clone(),
            "desktop_auto_arrange" => b(self.desktop_auto_arrange),
            "desktop_align_grid" => b(self.desktop_align_grid),
            "battery_percent" => b(self.battery_percent),
            "show_clock" => b(self.show_clock),
            "clock_seconds" => b(self.clock_seconds),
            "alt_tab" => b(self.alt_tab),
            "alt_tab_style" => self.alt_tab_style.clone(),
            "mouse_match" => b(self.mouse_match),
            "mouse_align" => self.mouse_align.clone(),
            "drag_match" => b(self.drag_match),
            "wallpaper_match" => b(self.wallpaper_match),
            "screen_inches" => self.screen_inches.clone(),
            "taskbar_left" => self.taskbar_left.clone(),
            "taskbar_right" => self.taskbar_right.clone(),
            k if k.starts_with("place_") => self.place_of(&k["place_".len()..]).to_string(),
            "widgets_panel" => self.widgets_panel.clone(),
            "widgets_style" => self.widgets_style.clone(),
            "widgets_columns" => self.widgets_columns.to_string(),
            "widgets_height" => self.widgets_height.to_string(),
            "gpu_cards" => self.gpu_cards.clone(),
            "gpu_temp" => b(self.gpu_temp),
            "gpu_value" => self.gpu_value.clone(),
            "gpu_label" => self.gpu_label.clone(),
            "widgets_notifications" => b(self.widgets_notifications),
            "stats_seconds" => self.stats_seconds.to_string(),
            "launcher" => b(self.launcher),
            "launcher_win_key" => b(self.launcher_win_key),
            "shortcut_win_n" => b(self.shortcut_win_n),
            "shortcut_win_a" => b(self.shortcut_win_a),
            "shortcut_win_v" => b(self.shortcut_win_v),
            "shortcut_win_tab" => b(self.shortcut_win_tab),
            "run_box" => b(self.run_box),
            "desktop_osd" => b(self.desktop_osd),
            "desktops_style" => self.desktops_style.clone(),
            "focus_minutes" => self.focus_minutes.to_string(),
            "break_minutes" => self.break_minutes.to_string(),
            "calendar_url" => self.calendar_url.clone(),
            "calendar_soon" => self.calendar_soon.to_string(),
            "world_clocks" => self.world_clocks.clone(),
            "link_meeting_music" => b(self.link_meeting_music),
            "link_meeting_focus" => b(self.link_meeting_focus),
            "link_focus_music" => b(self.link_focus_music),
            "weather" => b(self.weather),
            "weather_location" => self.weather_location.clone(),
            "weather_click" => self.weather_click.clone(),
            "weather_url" => self.weather_url.clone(),
            "fahrenheit" => b(self.fahrenheit),
            "update_check" => b(self.update_check),
            "update_branch" => self.update_branch.clone(),
            "github_token" => self.github_token.clone(),
            "max_fps" => self.max_fps.to_string(),
            "perf_log" => b(self.perf_log),
            "priority" => self.priority.clone(),
            k if k == "clips" || k.starts_with("clips_") => self.clips.get(k),
            _ => String::new(),
        }
    }

    pub fn set_bool(key: &str, value: bool) {
        Self::set(key, if value { "true" } else { "false" });
    }
}

/// Appends a line to `cascade.log` in the data folder. Only used for rare
/// events (the admin helper being set up or started), to help diagnose them.
pub fn log(line: &str) {
    use std::io::Write;
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let _ = std::fs::create_dir_all(dir());
    let path = dir().join("cascade.log");
    // Keep it small: start over past 64 KB, with the one before kept beside
    // it (what went wrong is often asked about hours later).
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 64 * 1024) {
        let _ = std::fs::rename(&path, dir().join("cascade.old.log"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "[{secs}] {line}");
    }
}
