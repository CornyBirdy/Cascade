# Windows' Settings, page by page, in Cascade

Every page and setting of Windows 11's Settings app (25H2, with the 2026 updates), and
where each one is in Cascade's Settings. Cascade is meant to be a better replacement, not
a worse one, so this list is the yardstick: when Windows adds a setting, it goes here.

- **Yes**: Cascade has it, on the page named.
- **New**: added in the "every Windows setting" update (December 2026).
- **Cascade's own**: Cascade replaces that part of Windows (Start, the taskbar, themes...),
  so its own setting does the job.
- **Classic**: a button opens Windows' classic window for it (Control Panel and friends,
  which work without Explorer).
- **No**: not possible, with the reason. Mostly: the setting only exists inside Windows'
  Settings app (a Store app that needs Explorer), it lives in the cloud, or it needs
  hardware Windows' own code talks to privately.

Cascade's own pages sit beside these: Personalisation (Theme & colour, Glass, Motion...),
Desktop (Taskbar, Start, Notch, Widgets, Windows & shortcuts), Apps & gaming > Game clips,
Privacy & security > Debloat, and the Cascade category.

## System

### Display
- Brightness: **New** (Display > Brightness & colour; laptop screens and DDC/CI monitors).
- Change brightness for content / based on lighting: **No** (only on panels with the
  sensor or the feature, set through the graphics driver's private interface).
- Night light, strength, schedule: **Yes** (Display > Night light; Cascade's own tint, works
  in shell mode).
- HDR (Use HDR, HDR video streaming): **Yes** for Use HDR. Streaming HDR video and Dolby
  Vision: **No** (per-display settings Windows keeps privately).
- Scale, resolution, orientation, refresh rate, multiple displays, identify, arrange, main
  display: **Yes**.
- Advanced display (info, refresh rate): **Yes**.
- Graphics (per-app GPU, HAGS, windowed games, VRR, Auto HDR): **Yes** (Apps & gaming >
  Gaming).
- Enhance video automatically: **New** (Display > More).
- Colour profile, calibration: **No** for now (Windows' Colour Management window covers
  it; no row yet).
- Remember window locations per monitor / minimise windows when a monitor is
  disconnected: **No** for now (kept in an undocumented place).
- Ease cursor movement between displays: **Cascade's own** (Display > Moving between screens).

### Sound
- Output and input device, volume, each device's level, balance, format, default for
  calls, turn off: **Yes**.
- Mono audio: **Yes**. During calls (communications ducking): **Yes**.
- Volume mixer: **Yes** (Cascade's mixer in the notch, plus Windows' own), auto ducker is
  Cascade's own.
- Enhance audio, spatial sound, sound scheme: **Classic** (Sound > More > classic Sound
  panel).

### Notifications
- Notifications on/off, sounds, on the lock screen: **Yes**.
- Each app's notifications: **New** (Notifications > Notifications from each app).
- Reminders and VoIP calls on the lock screen: **New**.
- Do not disturb, its schedule, during fullscreen: **Cascade's own** (Cascade's quiet hours,
  which hold its own and Windows' toasts).
- Focus sessions: **Cascade's own** (the focus timer widget).
- Welcome experience, tips and suggestions: **Yes** (Privacy & security > Debloat >
  Suggestions). Suggest ways to finish setting up: **New** (Notifications > Additional).
- Position of on-screen indicators: **Cascade's own** (the notch's volume and brightness
  pop-ups replace Windows' indicators).

### Power & battery
- Power mode, power plan, battery level: **Yes**.
- Screen and sleep (plugged in and on battery), hibernate: **Yes**.
- Energy saver (when it comes on, lower brightness): **Yes**.
- Power button, sleep button, lid: **Yes**.
- Battery usage per app: **No** (Windows keeps the history privately; Task Manager's App
  history is the nearest).

### Storage
- Space per drive, temporary files (Free up space): **Yes**; disk viewer is Cascade's own.
- Storage Sense on/off: **Yes**. When it runs, Recycle Bin and Downloads clean-up: **New**.
- Disks & volumes, Storage Spaces: **New** (Classic: Disk Management, Storage Spaces).
- Cleanup recommendations, where new content is saved, backup options, Drive
  optimisation: **No** for now (Disk Cleanup and the classic windows cover most of it).

### Nearby sharing
- **Cascade's own**: Quick Share (Network & devices > Quick Share), which also talks to
  Android phones.

### Multitasking
- Snap windows, snap layouts on maximise, suggestions, title bar shake: **Yes**.
- Snap layouts when dragging to the top, snap without reaching the edge: **Cascade's own**
  (Windows' are Explorer's and missing in shell mode; Cascade draws its own).
- Desktops: show windows from all desktops on the taskbar / in Alt+Tab, Alt+Tab shows tabs:
  **Cascade's own** (its taskbar, Task View and Alt+Tab).

### Advanced (was For developers)
- File Explorer: extensions, hidden files, full path, empty drives, protected system files:
  **Yes**, the last two **New** (System > File Explorer).
- Developer Mode, Sudo, Terminal, PowerShell execution policy, long paths: **New**
  (System > Advanced > For developers). Developer Mode, Sudo and long paths ask Windows
  for permission (they're for the whole PC).
- End task in the taskbar: **Cascade's own** (right-click an app on Cascade's taskbar >
  Force close).
- Remote Desktop: **Yes**. Dev Drive, Git in File Explorer, virtual workspaces: **No** for
  now.

### Activation, Troubleshoot, Recovery, Projecting, Clipboard, About
- Activation: **New** (Classic: Windows' activation window, About > Windows).
- Troubleshoot: **No** (Windows retired its troubleshooters into Get Help, a Store app).
- Recovery: reset, advanced startup, System Restore: **Yes**. Quick machine recovery: **No**
  (set up by Windows' recovery environment and Intune).
- Projecting to this PC: **No** (needs Windows' Wireless Display app).
- Clipboard history: **Yes** (and Win+V is Cascade's own). Sync across devices: **No**
  (cloud).
- Optional features: **Yes** (Classic). About, rename this PC, device and Windows
  specifications: **Yes**.

## Bluetooth & devices
- Bluetooth on/off, pair, connect, remove, battery: **Yes** (Cascade's own pairing prompts).
- Swift Pair notifications: **New**.
- Printers & scanners: **Classic**. Let Windows manage my default printer: **New**.
- Phone Link, mobile devices: **No** (Store apps).
- Cameras: **No** (Windows' camera settings page lives inside the Settings app).
- Mouse: primary button, speed, acceleration, wheel lines and sideways, inactive window
  scrolling, double-click, trails, Ctrl to find, hide while typing, snap to default, shadow,
  pointers: **Yes** (their look is **Cascade's own**: Personalisation > Mouse pointer).
  Mouse scrolling direction (2025): **No** for now (no documented setting).
- Touchpad: **New** page (Network & devices > Touchpad, shown when the PC has a precision
  touchpad): leave on with a mouse, cursor speed, sensitivity, single and two-finger taps,
  tap and drag, right-click corner, two-finger scroll, scrolling direction, pinch to zoom,
  haptic feedback and its intensity, click force, Windows' three- and four-finger swipes
  and taps, more touchpad settings (the maker's). Touchpad on/off itself: **No** (Windows
  only takes it from its own Settings). Single-finger edge scrolling and auto scrolling
  (2026): **No** for now.
- Touchpad gestures, **Cascade's own** (same page): three and four fingers up, down,
  sideways and tap, each set to Task View, show the desktop, switch apps, switch desktops,
  Start, widgets, controls, volume, music, middle click, back and forward, Nothing, or
  Windows' own. In shell mode Windows' gestures have nothing to talk to (Task View, Alt+Tab
  and search are Explorer's), so Cascade's take over; with Explorer, Cascade takes a gesture
  only once Windows' own is set to Nothing.
- Touch (three- and four-finger touch-screen gestures): **No** for now.
- Pen & Windows Ink: **New** page: handedness, visual effects, pen cursor. Pen menu and
  shortcuts: **No** (Explorer's pen menu). Cascade's own pen tablet driver has its own page.
- AutoPlay: **Yes** (Cascade's own AutoPlay box in shell mode), plus **New**: Windows' own
  "Use AutoPlay for all media and devices".
- USB: notify about USB problems, slow charging: **New**. USB battery saver: **No** for now.

## Network & internet
- Wi-Fi on/off, properties, metered, airplane mode, join networks, known networks: **Yes**.
- IP and DNS for each adapter, DNS over HTTPS: **Yes**.
- Mobile hotspot (band, security, power saving, devices): **Yes**.
- Proxy (automatic, script, manual): **Yes**.
- VPN, dial-up: **Classic**. Network adapters: **Classic**. Network reset: **Yes**.
- Network profile (public or private), network discovery, file and printer sharing:
  **New** (Network & internet > Sharing; Windows asks for permission to change them).
- Data usage, random hardware addresses, Ethernet metered: **No** for now.

## Personalisation
- Background (picture, fit): **Yes**. Colours (dark mode, accent, transparency, accent on
  title bars): **Yes**.
- Themes, Start, Taskbar, Lock screen look: **Cascade's own** (Theme & colour, Glass,
  Desktop pages, Lock screen). Windows' lock screen picture: **Yes**.
- Lock screen widgets and status: **No** (drawn by Windows' own lock screen).
- Dynamic Lighting: **No** by choice (lighting was taken out of Cascade).
- Text input (touch keyboard look), Copilot key: **No** for now.
- Fonts: **New** (Theme & colour > Fonts opens the Fonts folder).
- Device usage: **No** (only changes which tips Windows shows).

## Apps
- Installed apps (uninstall), startup apps, optional features, Programs and Features:
  **Yes**.
- Default apps (each kind of file, folders, pictures): **Yes**.
- Choose where to get apps: **New** (Installed apps > Advanced app settings; asks for
  permission).
- Video playback: **New** (Display > More > Enhance video automatically).
- App execution aliases, archive apps, offline maps, apps for websites, Actions: **No**
  (Store and packaged-app features with no outside setting).

## Accounts
- Your info, other users, accounts: **Yes** (About, and Windows' classic User Accounts).
- Sign-in options: ask for a password after sleep: **Yes** (Power & battery). Dynamic lock,
  restart apps after signing in: **New** (About > Sign-in). Windows Hello set-up, passkeys:
  **No** (enrolment runs inside Windows' Settings).
- Email & accounts, family, Windows backup, work or school: **No** (Store apps and the
  cloud).

## Time & language
- Set time and time zone automatically, time zone, sync now, extra clocks (Classic):
  **Yes**. Adjust for daylight saving time automatically: **New**.
- Show seconds, time in the tray, extra calendars: **Cascade's own** (its taskbar clock and
  World clocks).
- 24-hour clock, short date, first day of the week: **Yes**.
- Country or region, regional format: **New** (Time & language > Language & region).
- Keyboard layouts: **Yes** (Classic to add one). Windows display language, adding
  languages: **Classic** (needs Windows' language packs).
- Unicode UTF-8: **No** for now (switching back needs the language's own code page).
- Typing: text suggestions on the physical keyboard, multilingual suggestions,
  autocorrect, highlight misspelled words, typing insights: **New**.
- Speech (online recognition): **Yes**.

## Gaming
- Game Mode, Game Bar, background recording: **Yes**. Open Game Bar with a controller:
  **New**.
- Captures: **Cascade's own** (Clips).

## Accessibility
- Text size, pointer size, text cursor thickness, animation effects, always show
  scrollbars, dismiss notifications after, contrast themes: **Yes**.
- Colour filters: **Classic**. Text cursor indicator: **No** (drawn by Windows' own
  accessibility service, only set from its Settings).
- Touch indicator: **New** (Vision; touch screens only).
- Magnifier: open **Yes**; zoom steps, invert colours **New**.
- Narrator: open **Yes**; its keyboard shortcut **New**.
- Hearing: mono audio **Yes** (Sound); flash the screen for alerts **New** (Hearing).
  Captions: **No** (Live captions' settings are its own).
- Speech: voice access **New** (opens it). Voice typing: Cascade's own dictation (Win+H).
- Keyboard: sticky, filter and toggle keys, on-screen keyboard, underline access keys:
  **Yes**. Print Screen opens the snip: **Cascade's own** (Print Screen is Cascade's in
  shell mode). Mouse keys: **New**.
- Eye control: **No** (needs Windows' eye-control app).

## Privacy & security
- Windows Security: **Yes** for Cascade's own exclusion (Cascade > Files and data); the app
  itself **No** (a Store app).
- Find my device: **No** (cloud). Device encryption / BitLocker: **New** (Classic, About >
  Windows).
- General (advertising ID, launch tracking, tailored experiences), speech: **Yes**.
- Inking and typing, diagnostics, activity history, Recall: **Yes** (Debloat).
- Search permissions (history on this PC, your Microsoft account, work or school):
  **New** (Privacy & security > Search). SafeSearch: **No** for now. Searching Windows
  (the index): **Cascade's own** (Start's own file index).
- App permissions: camera, microphone, location, contacts, calendar, phone calls, account
  info, email, messaging, tasks, notifications, radios, app diagnostics, documents,
  pictures, videos, music, downloads, file system, screenshots, borders, Bluetooth, USB,
  motion: **Yes**. Voice activation, call history, generative AI: **New**. Presence
  sensing, automatic file downloads: **No** for now.

## Windows Update
- Check for updates: **Yes**.
- Pause updates (1 to 5 weeks) and resume, active hours (automatic, or from and to), get
  the latest updates as soon as they're ready, updates for other Microsoft products, get
  me up to date, download over metered connections, restart notifications, update history,
  uninstall updates: **New** (System > Windows Update). They're for the whole PC, so each
  change asks Windows for permission.
- Delivery Optimisation: **Yes** (Debloat). Optional updates, Windows Insider Program:
  **No** for now.
