# Roadmap

Features agreed on but not built yet. Tick them off (and move the notes to `CHANGELOG.md`) as they land.

## Quick fixes

- [ ] **Flashing app buttons:** when an app asks for attention, its taskbar button flashes, as on Windows' own taskbar. The shell hook is already there for windows opening and closing (`HSHELL_FLASH` is the missing message).
- [ ] **Win+1 … Win+9:** open or switch to the 1st … 9th app on Cascade's taskbar. Also Win+T (step through the taskbar's apps) and Win+B (the tray). (Win+1 … 9 already work in shell mode, where the keys are Cascade's own; beside Explorer they still go to the hidden Windows taskbar.)
- [ ] **Installed apps entry:** Setup writes an uninstall entry, so Cascade shows in Settings → Apps → Installed apps and can be removed from there.

## What the real taskbar has

- [ ] **Pin syncing:** follow Windows' own pinned-taskbar folder (`%APPDATA%\Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar`), so *Pin to taskbar* anywhere in Windows pins to Cascade. Bring the existing pins in on first run.
- [ ] **Jump lists:** right-click an app for its recent and frequent files and its own tasks (*New incognito window* and the like).
- [ ] **Start from the Windows setup on first run:** alignment, auto-hide, seconds on the clock and pins as they were on Windows' taskbar.

## Following Windows' settings

- [ ] **Animation and transparency switches:** when animations or transparency effects are turned off in Windows, Cascade's go off too. Text size follows Windows' text-size setting.
- [ ] **Narrator and keyboard access:** Cascade's taskbar, Start menu and panels can be read by screen readers and reached from the keyboard. The largest job here.

## Planned: game features (a separate package)

Game capture and clipping, in the spirit of Segra: instant replay and clips with a hotkey, a small clip library with trimming, and a light overlay. Like other heavy extras it is meant to be its own package, so Cascade stays debloated, and lives inside Cascade until then. Not built yet; Win+Alt+R screen recording already exists.

## Parked: live-service widgets (for the plugin idea)

Widgets that sign in to an online service are left out of Cascade itself, to keep it debloated. They wait for the plugin / DLC idea, where each customisation option is a separate package you install, so nobody carries code for services they don't use. Not decided yet; noted so they aren't built into the core by mistake:

- AI usage meters (Claude, ChatGPT and the like)
- Stripe and Shopify sales
- GitHub (pull requests, checks) and Linear (issues)
- Social feeds and follower counts
- Crypto prices and stocks

Everything the widgets panel has today works offline or with a single free, keyless source (the weather from Open-Meteo, your calendar's own iCal link).

## Not possible as things stand

- **Progress bars, overlay icons and badge counts on app buttons.** Apps hand these to Explorer directly; another program can't read them without running code inside Explorer.

## Shell mode (Cascade in Explorer's place)

Tried once on a real PC (taskbar, Start, shortcuts and tray worked). Fixed since: wallpaper, Win+I freezing, packaged apps not opening, virtual desktops, switching without signing out, snips. Still to do:

- [ ] **Check the fixes on a real PC**: the wallpaper (and Wallpaper Engine on it), the Claude app opening, switching now both ways, desktops (windows hide and come back, nothing lost after a restart of Cascade).
- [ ] **Desktop icons** on Cascade's desktop window.
- [ ] **Win+P, Win+K, Win+. and Win+Space** stand-ins.
- [ ] **Store apps' startup tasks** (the ones on Task Manager's Startup page that aren't in the registry or the Startup folder).
- [ ] **Per-screen and slideshow wallpapers** (Cascade shows Windows' one picture on every screen).

## Shell mode: as if Explorer never existed

Built (untested on a real PC so far): Windows' settings on Cascade's pages, notification pop-ups and Do Not Disturb, snapping by dragging, Win+P, Start searching files and settings, keyboard language (Win+Space and a taskbar widget), Controls' quick toggles, desktop icons, the emoji panel, Alt+F4 on the desktop, dictation (Win+H).

Still to do:
- [ ] **Desktop icons where you drag them** (they're arranged by name), and renaming in place (F2).
- [ ] **Keyboard on desktop icons** (Enter, Delete, arrows).
- [ ] **Emoji search by name**.
- [ ] **Screen recording**: a microphone track, and recording games in exclusive fullscreen (Windows' capture API instead of copying the screen).
- [ ] **Snip editor**: a ruler and protractor, shapes and arrows, and opening the snip in another app.
- [ ] **Cascade's own file manager** (big).

**Not possible**: the lock screen, sign-in, UAC prompts and the Ctrl+Alt+Del screen (Windows' secure desktop); pure Store apps (Calculator, Photos, Windows' Settings, Game Bar); casting (Win+K); apps' own buttons in notification pop-ups; setting default apps from another program.
