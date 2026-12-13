# Changelog

What changed in Cascade, newest first. Every push to the main branch is built and
published as a release (`build-N`), and its notes are the top section of this file.
Settings > Cascade > Updates > What's new opens the list.

## 2026-12-12
## 2026-12-13

**Added**
- **Six new cards for the widgets panel** (untested on Windows), each one shown or hidden on Settings > Desktop > Widgets > Panel cards. They're all off until you add them, and a card that's hidden reads nothing at all:
  - **Timers**: the focus timer (the same one as the notch's, with play / pause, reset and skip) and a quick countdown of 1, 5, 10, 15 or 30 minutes, with pause, +1 minute and cancel. When the countdown ends Cascade beeps and says so in the notch. **Open Clock** opens Cascade's Clock for the stopwatch, alarms and more timers.
  - **World clocks**: the time in up to six places (London, New York and Tokyo to start with), with how far ahead or behind each is and whether it's already tomorrow there. It uses Windows' own time zones, so summer time is right. Set the places in Settings > Desktop > Widgets > World clocks, by city or as `Name=Windows time zone`.
  - **Storage**: each of the PC's drives with its free space and a bar that turns orange past 90% full. Click a drive to open it in Files.
  - **Recycle Bin**: how many items are in it, their size, and how full it is against its size limit. **Open** shows it in Files. **Empty** empties it for good on a second click within a few seconds, so a stray click can't throw everything away.
  - **Recent files**: the five newest files in Downloads or Screenshots (a tab for each), with how long ago and how big. Click one to open it, or **Open folder** to show the folder in Files. Downloads still on their way are left out.
  - **Notes**: to-dos (click to tick one, × to remove it, type in the box and press Enter to add one, Clear done) and a quick note you click and type in. They're kept in `todos.txt` and `note.txt` in Cascade's data folder, and never leave the PC.
- **Battery on the System card**: laptops get a Battery row with the charge and whether it's plugged in (orange at 20% or less on battery).
- **Widgets working together** (Settings > Desktop > Widgets > Widgets working together, each off unless turned on): a calendar event starting pauses the music, or pauses a running focus timer; starting a focus session plays the music and its break pauses it.
- **Taskbar goes full width when a window is maximised** (untested on Windows): with the floating style, turn on Settings > Taskbar > Layout, exactly > *Full width when a window is maximised* (`taskbar_auto_full`, off by default). While a window is maximised on a screen, that screen's taskbar becomes one flush bar across the screen, and floats again as islands once none is. Each screen decides for itself. Cascade looks every 0.4 seconds, only while the option is on.
- **Per-screen taskbar contents** (untested on Windows): Settings > Taskbar > Other screens now has *Search box on other screens* (`taskbar_screen_search`) and *Only running apps on other screens* (`taskbar_screen_running`), both off the old behaviour by default: the second one leaves the pinned apps to the main screen's taskbar, so the others show just what's open. "Show windows only from this screen" was already there as *Apps on each taskbar*; both are found by searching "multi monitor" or "per screen".
- **Files' preview pane** (untested on Windows): Alt+P (or View > Show > Preview pane) shows what's inside the file picked on the right, as Explorer's does. It uses Windows' own preview handlers (text, pictures, PDF, Office and anything an app has added one for), run in their own process, so a broken handler can't take Files down. A plain text file with no handler shows its first lines; anything else falls back to the details pane's picture and facts. It's one or the other as in Explorer: Alt+Shift+P is the details pane, and the choice is remembered. The preview lets go of its file before a rename or delete, so it can't hold it open.
- **Ctrl+Shift+T brings back a closed Files tab** (untested on Windows): the last ten closed are kept, newest first.
- **Start search finds more** (untested on Windows): besides apps, tools, settings and answers, typing a name now also offers the **files you opened lately** whose names match (from Windows' Recent list, up to three, under the settings), on top of the files and folders it already finds by name. **Typed paths open in Files:** `C:\Users\you\Documents`, `D:/games`, `\\nas\share`, `~\Downloads` or `%APPDATA%` shows the folder (or file) at the top of the list, and Enter opens it in Files. End a folder with a slash to list what's inside it, or stop part way through a name to see the folders and files that start that way. File lookups wait for a short pause in typing and are dropped when you type on, so a search never piles up behind the next key, and a folder of a million files can't hold it up (only the first few thousand entries are looked at). Two new switches in Settings > Start menu > What Start shows: **Files in search** (turn off to stop name searches for files and folders; typed paths still open) and **Recent files in search**.

**Changed**
- **Settings has sub-menus, as Windows' Settings does** (untested on Windows): the sidebar is down from 22 pages to Home and 7 categories (Personalisation, Desktop, System, Network & devices, Apps & gaming, Privacy & security, Cascade). Each category opens a list of pages, and long pages are split into smaller ones you go into (Taskbar > Other screens, Display > Night light, Sound > Auto ducker, Network & internet > IP and DNS...), instead of "More options" folds. Breadcrumbs over each page show where you are and can be clicked; the back arrow, the mouse's back button, Alt+Left or Backspace go up a level, back to where you were scrolled. Every setting is still there, each on exactly one page.
- **Search shows where a setting lives**: results are grouped under where they are ("System > Display > Night light"); click a heading to open that page, or click a result's card (not its switch) to go to the setting on its page, scrolled to and lit up for a moment. Settings answers in Start's search open the right page at the setting too, and Windows' own `ms-settings:` links land on the matching page (Mouse, Night light, Proxy, Default apps...).

## 2026-12-12

**Added**
- **Snap layouts on the maximise button, as the shell** (untested on Windows): rest the pointer on a window's maximise button and the snap layouts drop down under it (halves, thirds, two thirds and one, a wide middle, a half and two quarters, quarters); click a part and the window takes it. Windows' own flyout is drawn by Explorer, so with Cascade as the shell it never came; Cascade now shows its own. It works on any window whose maximise button tells Windows what it is (normal windows, browsers and apps that support snap layouts, Cascade's Files); admin windows are left alone. It follows Windows' *Show snap layouts when I hover over a window's maximise button* switch.
- **Snap suggestions, as the shell** (untested on Windows): after a window snaps into part of the screen (dragged to an edge, corner or one of the layouts at the top, picked on the maximise button, or Win+Left/Right), the rest of the screen shows your other windows with live pictures, icons and titles. Click one and it glides into that place, then the next empty place is offered. Esc, a click anywhere else, or moving the snapped window puts them away. Places another window already fills are skipped. Like the layouts, Windows' Snap Assist is Explorer's and didn't exist with Cascade as the shell. It follows Windows' *When I snap a window, suggest what I can snap next to it* switch.
- **More in Start's right-click menu** (untested on Windows): right-click an app in Start for Open, Run as administrator, Pin to taskbar, **Open file location** (the program's folder opens in Files with the program picked out), Copy path, Uninstall and Properties. Each shows only where it applies: Store apps have no file, so they get no file location, path or Properties; Cascade's own apps get just Open and Pin.

**Fixed**
- **The snap layouts at the top of the screen show every time** (untested on Windows): dragging a maximised window out by its title bar never snapped (no layouts, no edges), and neither did a window that changed size as it was dragged (out of a place Windows snapped it to, or onto a screen of another scaling), because Cascade took any change of size for a resize. Cascade now asks the window whether its title bar or an edge was grabbed. A maximised window can be snapped once it's been pulled away from the top of the screen. Snapping also works with the mouse buttons swapped, and follows Windows' *Snap windows* and *Show snap layouts when I drag a window to the top of my screen* switches.
- **Other apps' Open with box shows Cascade's menu, as the shell** (untested on Windows): when another app asked Windows to choose an app for a file (a file nothing is set to open, "Choose another app" in its menu, or its own Open with button), Windows' box still came up in a corner of the screen, since nothing places it without Explorer. Cascade's own windows already showed Cascade's Open with menu instead; now other apps get it too, over the app's window, with the same suggested apps, More apps, "Always use for .ext files" and "Look for another app on this PC". An app that asks to be made a type's app gets an "Always open .ext files with" list. Windows draws its box through one helper that apps ask for (OpenWith.exe); while Cascade is the shell, Cascade answers for that helper for you only (a per-user registration, removed again when Explorer is the shell). Apps running as administrator still get Windows' box. `cascade.log` has "open with:" lines for each request.
- **The pointer stuck at the edge between screens while dragging a window slowly** (shell mode, untested on Windows): Windows holds the pointer at an edge another screen sits against while a window is dragged, so its own snapping can catch it there, and only a quick flick got through to the next screen. Cascade snaps windows itself in shell mode (and already catches the pointer a little further in at such edges), so it now switches Windows' own snapping by moving off for the session while Cascade's snapping is on, and the pointer runs straight on at any speed. Windows' setting is only changed for the running session and is put back as saved when Cascade closes or its snapping is turned off (signing out puts it back too). A maximised window dragged out by its title bar now snaps with Cascade's snapping too, since Windows' no longer does it. `cascade.log` has a "snap: Windows' own snapping by moving" line when it's switched.
- **The snap layouts at the top of the screen show every time** (untested on Windows): dragging a maximised window out by its title bar never snapped (no layouts, no edges), and neither did a window that changed size as it was dragged (out of a place Windows snapped it to, or onto a screen of another scaling), because Cascade took any change of size for a resize. Cascade now asks the window whether its title bar or an edge was grabbed. A maximised window pulled out by its title bar is snapped once it has left the top of the screen, so the layouts don't drop down the moment it comes out. Snapping also works with the mouse buttons swapped, and follows Windows' *Snap windows* and *Show snap layouts when I drag a window to the top of my screen* switches.
- **Files' maximise button shows the snap layouts**: it now tells Windows it's a maximise button, so Windows' own snap layouts appear on it when Explorer is the shell, and Cascade's do when Cascade is.
- **Open apps really go under their pins now** (untested on Windows): the dock still showed some apps twice. A window that had once got a button of its own (because it opened before its program gave it the app's id, before the pin's program was known, or before you pinned the app from Start) stayed on that button for good, even once it matched the pin. Each window is now checked against the pins every time the dock looks, so it moves under its pin and the extra button goes. Steam is matched too: its window belongs to `steamwebhelper.exe` in a folder below `steam.exe`, and Steam's Start entry names its program only through Windows' made-up id for it, which the dock now reads. Games in a Steam library never go under the Steam pin. Pinning an app from Start puts the pin with the other pins, not after the open apps.

## 2026-12-11

**Added**
**Changed**
- **More options is organised** (untested on Windows): each command shows once (no more doubled File Locksmith and PowerRename), and they sit under small headings: Pin and library, Archives, Developer, Media, Share and restore, Tools, Other.
- **Icons load faster** (untested on Windows): in Files, rows scrolled past before their icon or thumbnail was fetched are dropped from the queue rather than still fetched, so after a fast scroll (or moving to another folder) the icons on screen come first and no time is spent on the rest. A file waiting on its thumbnail shows its plain icon meanwhile (and keeps it if there's no thumbnail), as Explorer does, rather than an empty square. Icons for kinds of files and the plain folder are kept for every Files window, so a new window shows them at once. Four threads fetch icons in Files instead of three, and the dock and Start load icons on three threads instead of one, and read much less of each program to size its icon.

**Fixed**
- **A stuck icon no longer holds the others up** (untested on Windows): Files, the dock and Start asked Windows for each icon and thumbnail with no time limit, so one file that hung (a network drive that's asleep, a USB drive spinning up, a broken thumbnail handler, a cloud file) held up every icon behind it, sometimes for good. Now an icon gets 2.5 seconds (a thumbnail 6, the dock and Start 3) before the plain icon for its kind of file stands in, and the rest carry on. Once one file on a network share or USB drive is stuck, the others on it get plain icons straight away rather than each waiting its turn, and they're all fetched again as soon as the drive answers; the stuck one's real icon still shows up if it comes late.
- **Folder shortcuts open in Files**: a shortcut (.lnk) to a folder, from Start or anywhere Cascade opens it, now opens the folder in Cascade's Files rather than File Explorer.
- **Open apps go under their pins in the dock** (untested on Windows): an app pinned from Start (Opera, Discord and the like) showed a second icon of its own once it was open, because the pin is Start's entry while the window is the program it starts (Opera's launcher starts `opera.exe` in a version folder, Discord's `Update.exe` starts `Discord.exe`). Windows now go under the pin with the running line, as on Windows' taskbar: when the window carries the Start entry's app id, when its program is the one the entry starts, or when it's that program's own app in the folder it's started from. Unpinning from the top bar unpins that pin too.
- **Cascade's lock clock** (untested on Windows): the stacked clock put "AM" in the minutes ("10 / 17 AM"); every lock clock now shows just the time, like Windows' own. The lock also stays up for about half a second before Windows locks, so the clock can be read.

**Removed**
- **Lighting (RGB) and OpenRGB**: the Lighting page, the app in Start, the lighting engine and the OpenRGB copy Cascade used to fetch are gone, because OpenRGB didn't work well enough with some products. At idle this stops two extra processes (OpenRGB and the lighting engine). On the next start Cascade closes what an older build left running and deletes `OpenRGB` and `lighting.json` from its data folder (about 48 MB). If Administrator rights were turned on in Lighting, the PawnIO driver it installed stays (remove it in Settings > Apps if nothing else uses it).

## 2026-12-05

**Added**
- **Network icons that say what's wrong** (untested on Windows): the Wi-Fi tile in Controls and the taskbar's network icon now show Ethernet, Wi-Fi with 1 to 3 arcs lit by signal, connected with *no internet* (an amber badge, for Wi-Fi and for Ethernet), Wi-Fi *not connected*, *searching*, Wi-Fi *off*, airplane mode, and no network. The Wi-Fi tile's second line says the same in words, and on a PC with no Wi-Fi it shows the Ethernet link instead of "Unavailable".

**Changed**
- **Controls' tiles and quick toggles look better** (untested on Windows): the three tiles tint when on, and the five quick toggles (Airplane, Night light, Hotspot, DND, Auto duck) now have an icon above their label.

**Fixed**
- **The volume and brightness pop-ups show on every key press** (untested on Windows): at full volume or full brightness (or silent and dimmest), a press changed nothing, so Windows said nothing and no pop-up came. The volume keys now always show it, and the brightness pop-up no longer waits for the level to change.

## 2026-12-04

**Added**
- **Tools show the time left** (untested on Windows): while a tool runs with a progress bar (video and audio conversion, compression, downloads of FFmpeg and the like, and the batch picture tools), the line under the bar now adds *about 3 min left*. It says *Calculating…* until it has a few seconds of progress to go on, is smoothed so it counts down rather than jumping, and over several files it works out the time for the whole batch, not each file.
- **Eject for USB drives, memory cards and discs** (untested on Windows): right-click a removable drive in Files (in This PC or in the sidebar) and Eject is now in the menu, with Format and Properties beside it, as in Explorer. It locks and dismounts the drive and asks Windows to stop the device, so it is safe to unplug; discs open their tray. If the drive is busy, a message says so and names the programs running from it (and what Windows says is holding it). A Files tab open on the drive moves to This PC first, so Files itself never keeps it busy. Works from the desktop's drive icons in shell mode too.

**Fixed**
- **Folder sizes in Files are the real total** (untested on Windows): a folder could say 12.9 KB with a 1 GB file inside, because the size came only from instant search's index, which can miss a file that was written or grown since it last looked. The index now gives a quick first answer, and every folder is then added up from its files on a background thread (the window never waits) and that total replaces it. A folder with no answer yet shows *Calculating...* in the Size column and the details pane.
- **Files' scrollbar can be dragged** (untested on Windows): the scrollbar at the right of the list was only drawn, so pressing on it started a selection box instead, and dragging it did nothing. Now, as in Explorer, dragging the thumb scrolls the list with it (straight away, no glide), clicking above or below the thumb scrolls a page that way and keeps paging while it's held, and the bar widens on a faint track while the pointer is on it. Works in Details and Icons views; the mouse wheel is unchanged.

## 2026-12-03

**Added**
- **Files, Ctrl+Z undoes a delete** (untested on Windows): items sent to the Recycle Bin from Files (Delete, Ctrl+D) are put back where they were with Ctrl+Z, and deleted again with Ctrl+Y. The status bar says what came back, or that some couldn't (emptied from the bin, or the name is taken). Items that went for good (Shift+Delete, or too big for the bin) can't come back: the status bar says so, and Ctrl+Z on them says it can't undo, rather than undoing something older.
- **Files shows what kind of drive each one is** (untested on Windows): on *This PC*, each drive now says if it's an *NVMe SSD*, *SATA SSD*, *SSD*, *HDD*, *USB drive*, *SD card*, *DVD/CD drive* or *Network drive*, at the right of its name in Icons view and in the Type column in Details. It's asked from the drive itself (no admin needed), once per drive, while the folder loads off the window's thread; if Windows won't say, the usual "Local Disk" stays.

**Fixed**
- **Percentages work in Start's calculator, and the search box has a text cursor** (untested on Windows): `26.7+15%` now answers 30.705 (a plus or minus a percentage means that percent *of the first number*, like Windows' and Google's calculators), `15% of 80` gives 12, `50%*8` and `200/50%` use the plain fraction, and a lone `15%` is 0.15. `7%3` is still the remainder. In the search box, **Left** and **Right** now move the text cursor (before, typing could only go on the end), **Home** and **End** jump to the ends, **Ctrl+Left/Right** jump by word, and Backspace and Delete work at the cursor. Up and Down still move through results. The box has no scrolling for very long text, so the cursor stays at the right edge once the text is wider than the box.
- **Liquid Glass keeps up with what moves behind it** (untested on Windows): the glass now takes a new picture of what's behind it once for every frame your screen shows (144 a second on a 144 Hz screen), right after Windows puts that frame up, instead of on a timer Windows rounds to about 64 a second. Before, a window dragged behind the taskbar showed through the glass a few frames late. The glass also keeps at most one frame queued on the graphics card. The log's `liquid glass: over 15s` line now says how it's being kept live and lists every pane, and each pane says once when it first comes on, so a panel missing its glass shows up there. (Screenshots, Snip and screen recordings never show the GPU glass: it's left out of every screen copy, which is how it sees what's behind itself. Judge it by eye or with a phone photo.)
- **Settings' cards stay Acrylic** with every look: Liquid Glass no longer gives the cards on Settings' pages its sheen and lit rim, so the page doesn't look like the glass it's setting up.
- **Video tools decode on the GPU too, so they run faster** (untested on Windows): with an NVIDIA, Intel or AMD encoder picked, **Compress video**, **Convert video**, **Trim video** (Exact) and **Merge videos** (Re-encode) now also decode the video on the GPU instead of the processor, which was what held the GPU encoder back (Video Decode at 0% in Task Manager). On NVIDIA the frames stay on the GPU the whole way: they're resized and made 8-bit there (`-hwaccel cuda -hwaccel_output_format cuda`, `scale_cuda`); Intel and AMD use Windows' own GPU decoding (`-hwaccel d3d11va`), and so do **Video to GIF** and **Extract frames**. If the GPU can't decode a file (an unusual codec or format), the job runs again with the processor decoding, so it still works, and the result says so. Advanced has a new **Decoding** choice (*With the encoder*, *GPU* or *Processor*; GIF and frames: *GPU* or *Processor*), and *What this will do* says where it's decoded. Extra FFmpeg options keep NVIDIA's frames in memory, in case they add filters that only work there.
- **Smoother scrolling in Settings** (untested on Windows): Settings now steps its scrolling, fades and knobs in time with your screen (up to the *Frame-rate cap*, e.g. 144 a second) instead of on a timer Windows rounds to 64 a second, which stuttered against a fast screen. The cards' shadow and edge (with *Layered surfaces* on) are now drawn once per size and copied, rather than four fills and a gradient for every card on every frame, and whether each look is in use is worked out once instead of every frame. Scrolling also settles a little quicker.
- **Home is slimmer** (untested on Windows): the page shortcuts (*Make it yours*) now come first, and the looks follow as one row of small pictures with their names (all six in a row on a wide window) instead of two rows of big cards at the top. Point at a look and the row says what it is. *Your looks* only shows once you've saved one. First-run setup keeps the big look cards.

**New**
- **Choose where Tools save** (untested on Windows): every tool window (Compress video, Resize, Convert, PDF and the rest) has a **Save to** button above Start. Pick a folder and each run makes its own folder inside it; the choice is remembered (`tools_output_dir`), **Reset** goes back to Downloads\Cascade Tools.
- **Auto duck toggle on the notch's Controls** (untested on Windows): the quick toggles now include **Auto duck**, which switches the auto ducker (`ducker`) on and off without opening Settings (the apps it listens for and lowers are still chosen in Settings > General). Controls is also tighter: slimmer tiles and toggles and closer sliders, so the five toggles fit on one row and the mixer starts higher. Do Not Disturb is labelled **DND** to fit.
- **One rename tool, and one Properties for many** (untested on Windows): Start's **Rename files** tool now opens Rename in bulk (on the files you drop on it, or ones you pick), so there is one rename experience. In Files, **Alt+Enter / Properties with several items selected** shows one combined dialog (total size, what they share) instead of only the first.
- **Rename in bulk, Cascade's own PowerRename** (untested on Windows): select files or folders in Files (or on the desktop), right-click > **Rename in bulk**, or press **Shift+F2** in Files (Files' *More* menu has it too; with nothing selected it takes everything shown). A window opens with a live preview of every new name beside the old.
  - **Search for / Replace with**: plain text, or **Regular expressions** (groups `$1`, `$2`, the whole match `$&`, `^` to add at the start and `$` at the end, lazy and greedy repeats, look-ahead; Cascade has its own small engine, so nothing is added to the program, and a pattern that would run away gives up instead of freezing). **Match case** and **Every match** (or just the first) are switches.
  - **Change** the name, the extension or both, **Files** and/or **Folders**, and the **Capitals** (lowercase, UPPERCASE, Title Case with the small words left down, Sentence case; with nothing to search for they still apply to the name).
  - **Counters and dates** go in the replacement, as in PowerRename: `${start=1,increment=1,padding=3}` gives 001, 002, 003 in the order the items were selected, and `$YYYY $YY $MMMM $MMM $MM $DDDD $DDD $DD $hh $mm $ss` are the item's date and time last changed (local time). The **Insert** button adds them for you.
  - **Problems are shown before anything changes**: a name that's already taken, two items that would end up with the same name, an empty name, a character Windows doesn't allow, a name ending in a dot or space, a name Windows keeps for itself (CON, NUL, COM1...) or one that's too long show in red with why, and **Rename** waits until they're sorted. Tick boxes in the list leave items out (the box at the top ticks or unticks all). A folder and something inside it are never renamed together (only the folder).
  - **Rename** goes through temporary names, so names can be swapped or shifted along (a to b, b to c) and changing only capitals works; an item that can't go is put back and listed. **Undo** takes the whole rename back, and what was renamed is also handed to the Files window that opened it, so **Ctrl+Z** there undoes it (and Ctrl+Y does it again). The window is `cascade.exe --rename <file with the paths>`. The older *Rename files* tool in Start stays as it was.
- **Cut files fade, and the Recycle Bin has its own columns and commands** (untested on Windows), in Files:
  - **Cut** now fades the files' icons until they're pasted, or until you press Esc (which cancels the cut, as in Explorer). It follows the clipboard, so files cut in Explorer fade here too.
  - **Recycle Bin**: the columns are Name, **Original location** and **Date deleted** (and Size), and Sort by can use them. The command bar shows **Empty Recycle Bin** and **Restore all items** (or **Restore the selected items** once something is picked), and so does the menu on empty space. Right-clicking an item gives the Recycle Bin's own menu (Restore, Cut, Delete, Properties); Delete there deletes for good, after Windows asks. The details pane also gives the original location and the date deleted. Item type and Date modified aren't shown as columns.
- **Files animates** (untested on Windows): rows, tiles, sidebar entries, tabs and buttons light up with a short fade instead of snapping on, tiles lift their picture a little, and the list glides to where the mouse wheel or the arrow keys take it, instead of jumping. It's stepped once per screen refresh (smooth at 144 Hz) and repaints only the part that moves. Settings > Motion > *Files* (or `files_animation = false`) turns it off, and so do *Animations* and Windows' own Animation effects.
- **Signing in looks better** (untested on Windows): when Cascade starts after you sign in, its parts come in instead of popping up. The taskbar rises out of its edge with its apps popping in one after another, the notch drops in, and the desktop icons fade up column by column, all within about a second. Settings > Motion has a **Signing in** card and four styles to pick from pictures (point at one to see it play): **Rise** (just that), **Focus** (the wallpaper starts softly blurred and comes into focus as everything comes in), **Lift** (Cascade's lock, with the clock, lifts away) and **Fade** (everything fades up from black). *When unlocking too* (`login_unlock`, on) plays it each time you come back from the lock screen as well: the cover is put up while Windows' lock screen is showing, so it's already there when the desktop comes back, with no flash. **Play it now** shows it without signing out. Focus, Lift and Fade cover the desktop at sign-in only in shell mode (with Explorer as the shell its desktop is already up by the time Cascade starts, so only the parts come in then); on unlocking they work either way. The Glass dock look signs in with Lift, Quiet with Fade and Playful with Focus. `login_animation`, `login_style = rise | focus | lift | fade`. It's off with *Animations* off or Windows' *Animation effects* off.
- **Lock screen page** (Settings > Lock screen, untested on Windows):
  - **Cascade's lock**: Lock in Start, Win+X and the power menu now first brings up Cascade's lock (your wallpaper softened, with a big clock), and Windows locks a third of a second later. With *When unlocking too* on, it's what you see go when you come back. Pick its **Clock** from pictures: *Centre* (as Windows 11), *Stacked* (big hours over minutes), *Corner* (as Windows 10) or none (`lock_animation`, `lock_clock`). Win+L is Windows' own key, so it locks straight away as before.
  - **Windows' lock screen picture** can follow your wallpaper (`lock_picture = wallpaper`): it's set again whenever the wallpaper changes. *Your own picture* now sets it for you only, the way Windows' Settings does, with no permission prompt (it used to set one for the whole PC, which Windows then shows as "managed by your organisation" and which hid any picture set in Windows' Settings). If that older whole-PC picture is there, the page says so and **Clear** takes it away.
  - **Skip the lock screen**: straight to signing in, without the picture to dismiss first (Windows' own policy; Pro, Enterprise and Education follow it, Home ignores it; asks for permission).
  - Windows' lock and sign-in screens themselves are drawn by Windows (Winlogon), not the shell: their clock and layout can't be changed by Cascade or any other program without replacing how you sign in, which Cascade won't do.
- **Start's own settings are back in view, and the left column can be arranged** (untested on Windows): the Start layout pictures are now a starting point, not the whole choice. Under them, without opening *More options*, are a **Left column** board (drag Pinned, Recent and Tools into the order you want, or into *Left out*; click one to show or hide it), and the *All apps list*, *Sidebar*, *Compact sidebar*, *Tools*, *Pinned columns*, *Pinned rows* and *Height* settings. None of these were removed by the new Settings, they had only been folded away. The order is `start_order` (`pinned,recent,tools`).
- **Tools in Start's left column** (untested on Windows): Settings > Start menu > *Where the tools sit* (`start_tools_place`) can now be **Left column** instead of the **Tools button**. The tools then sit in the left column like Pinned and Recent, as tiles grouped by kind that scroll on their own under the wheel, with an **All** button for the full page (search and category chips; Tab still opens it too). A tool opened from the column goes back to the home view when you leave it. The *Tools button* placement is the default and works as before.
- **Advanced settings in the file tools, and presets that say what they do** (untested on Windows): a tool window now spells out what its current choice will do, live, in a box above the button ("H.264 on the processor (libx264) · quality CRF 27 (lower is better) · size kept · frame rate kept · sound AAC 128 kbps · MP4"), and an **Advanced** button under the options opens the settings behind the presets, one by one, so you can change just the part you care about. The presets stay as one-click starting points: every Advanced item starts on *From the preset* (or blank), and closing Advanced puts the presets back. While a tool runs it shows the exact command it's running, and when it finishes it shows the settings used, the command (**Copy command** copies the full one) and, for compress and convert, how each file changed ("clip.mp4: 480 MB → 41 MB (−91%)").
  - **Compress video**: video codec (H.264, H.265/HEVC, AV1, VP9, on the processor or an NVIDIA, Intel or AMD GPU: pick the encoder in the row above), quality number, a bitrate in kbps or a size to fit in MB, height (up to 2160p, never enlarged), frame rate, speed, sound (kept, 192 to 64 kbps, or removed), MP4/MKV/MOV/WebM, and extra FFmpeg options typed as you would on the command line. **Convert video** has the same, except the container (that's the *Into* row); converting to MKV still copies without re-encoding until you change something. **Trim video** (Exact cuts) and **Merge videos** (Re-encode) get codec, quality, speed, sound and extra options, and Trim an encoder.
  - **Convert audio and Audio from video**: bitrate, sample rate, mono or stereo and extra options. **Video to GIF**: colours, dithering and whether it loops. **Compress pictures**, **Convert pictures** and **Resize pictures**: an exact JPEG quality (and an exact largest side when compressing). **Zip**: fastest or smallest compression. **Download video**: MP4, MKV or WebM, the sound-only format, and extra yt-dlp options.
  - H.264 output is now 8-bit 4:2:0 (`-pix_fmt yuv420p`) on the processor, NVIDIA and AMD, which plays everywhere and stops 10-bit footage from failing on the GPU encoders. A preset's quality follows the codec you pick (H.265 and AV1 use higher numbers for the same look). VP9 has no GPU encoder, so it says so and uses the processor.

**Fixed**
- **Files: icons load faster, Sort by has Ascending and Descending, and the Recycle Bin reads like Explorer's** (untested on Windows):
  - **Icons**: they were fetched one at a time, in the order asked, so after a scroll the rows you could see waited behind the ones you'd passed. Now three threads fetch them, what's on screen goes first (icons ahead of video and picture thumbnails), and a run of arrivals redraws once. Folders without a look of their own, and files in the Recycle Bin, share one icon each by kind instead of each asking the shell for theirs, which is what made a folder of folders (or a full bin) fill in slowly.
  - **Sort by** (the command bar and the menu on empty space) lists the columns, then **Ascending** and **Descending** apart, ticked as Explorer's are. Picking another column keeps the way you'd chosen; clicking a column's title still starts dates and sizes with the newest and biggest.
  - **Folders first** now applies when sorting by name only, as in Explorer: sorted by date, type or size, folders and files mix by the column. In the **Recycle Bin** nothing is folders-first, and it opens sorted by Date deleted, newest first.
  - **Recycle Bin names**: items showed their whole old path as their name ("C:\Users\you\Downloads\clip.mp4", cut short), which hid the file name. The name is now just "clip.mp4" (with its extension unless Windows hides them), and the folder is in Original location.

## 2026-12-02

**Fixed**
- **Snapping Cascade's own windows, and at edges between screens** (shell mode, untested on Windows): dragging Settings (or another of Cascade's own windows) to an edge did nothing but Windows' own maximise at the top, because Cascade's snapping never heard that its own windows were being moved. They now snap like any other window, so on a vertical (portrait) monitor a side edge gives the top or bottom half, the bottom edge the bottom half, and the corners quarters. An edge another screen sits against (a portrait monitor beside a wide one, say) now catches the pointer a little further in (10 px at 100% scaling) instead of only on its last couple of pixels, since the pointer runs straight on to the next screen there.

## 2026-12-01

**New**
- **Minimise and restore in Windows or Mac style** (untested on Windows): Settings > Motion now has *Minimise style* and *Restore style* (`min_style`, `restore_style`), each **Windows** (the window shrinks into its taskbar button and fades, and grows back out of it) or **Mac** (the genie: the window bends towards its button and pours into it, and pours back out). Point at a picture to see it play. The Minimise card on the Motion page now plays exactly what your windows do, with the same shapes. The Glass dock look uses the genie. The genie follows the taskbar to whichever edge it's on.
- **Cascade's apps follow your theme (untested on Windows)**: Calculator, Clock, Notepad, Paint, Media Player, Sound Recorder, Camera, the photo viewer and the Tools windows used to be one flat dark grey whatever you picked. They now follow Settings > Glass & colour: light or dark as Windows' *Dark mode for apps* says, the wallpaper showing softly behind them as Windows 11's Mica (when Windows' *Transparency effects* is on), Acrylic or Liquid Glass (clearer, with a sheen and a lit rim on cards and buttons), your *Corners*, and *Accent colour on the glass* tinting the window. *Layered surfaces in apps* gives cards soft shadows and puts a page layer beside the side bar, in Settings too. An open app picks up a change when you switch back to it. **Paint** has a new look: a ribbon of named groups (File, Edit, Tools, Size, Colours, Image), the tool in use marked with an accent bar, the canvas lifted off a sunken workspace, the pen's outline under the pointer, and a status line with where the pointer is and the zoom (with *Fit*). Notepad's text sits on a page; Calculator's digits stand forward of its other keys.
- **A new Settings that's easier to set up (beta)**: Settings now opens on **Home**, with six ready-made **looks** (Cascade, Glass dock, Quiet, Classic left, Gaming rig and Playful) drawn on your own wallpaper. Click one and pick which parts to take (glass and colour, taskbar, Start, notch, widgets, windows and motion); what you had is kept as a "Before…" look, and **Undo** puts it straight back. **Save look** keeps your own setup as a look too. The sidebar is grouped into *Customise*, *Library* and *Windows*. The Taskbar, Start, Notch, Glass & colour and Windows & keys pages lead with pictures to click (taskbar layouts, Start layouts, notch shapes, Alt+Tab styles and window corners) and a live preview, with the fine tuning folded under **More options** (nothing was removed, and search still finds every setting). A new **Motion** page has one switch for every animation (`animations = false` turns them all off) and a card for each, and **Features** is a library of every extra as a card with a picture and what it costs, filtered by kind. A new install starts with a five-step **setup** (look, taskbar and Start, extras, and whether to run as the shell), and Settings > General > *Run setup* goes through it again.
- **Tools in Start**: Start now has a toolbox of everyday tools, so the Win key gets you to them as well as your apps. Click **Tools** at the top right of Start (or press **Tab**) for a page of tiles grouped into Pictures, Text, Developer, Files & PDF, Audio, Video and PC, with chips to jump between groups; typing filters them. You can also just search: a tool's name or job (`resize`, `qr`, `json`, `merge pdf`, `gif`) offers it among your apps, and `base64 hello`, `hash hello` or `case Hello World` opens the tool with that text already in it.
  - **Answers as you type, right in Start**: text case, word and character count, link cleaner (strips tracking bits and unwraps Google and Facebook redirect links), translate (opens Google or Bing Translate), lorem ipsum, QR code (drawn in Start; copy it or save a PNG), JSON format and minify, Base64, URL encode, hashes (MD5, SHA-1, SHA-256, SHA-512), UUIDs, timestamps and dates, colour values (hex, RGB, HSL), passwords, Keep awake (30 min, 1 h, 2 h or until turned off) and Share Wi-Fi (your network's password and a QR code to scan). Tools that work on text start with what you last copied, selected so typing replaces it. Click a row (or Enter) to copy it.
  - **Tools that work on files open a small window**: drop files on it (or Add files, Add folder, Paste picture), pick options and press the button; results go to a new folder in Downloads\Cascade Tools, and Show files opens it. Pictures: resize, convert (PNG, JPG, BMP, TIFF, GIF, WebP), compress, remove location and camera details, rotate and flip, pictures to PDF, copy text from a picture (Windows' own OCR) and read QR codes. Files & PDF: zip (ZIP, 7z, TAR.GZ), unzip (ZIP, 7z, RAR, TAR), merge, split, keep or remove and rotate PDF pages, Markdown to PDF, checksums (and compare with one you paste), find duplicate files (optionally moving extras to the Recycle Bin) and rename many files at once (with a live preview). Audio and video: convert, trim, compress (or to fit 10, 25 or 50 MB), merge videos, video to GIF, save frames, take the sound out of a video, transcribe speech to text and subtitles, and download a video from a link. Plus a screen colour picker with a magnifier.
  - **Big helpers only when you use them**: audio, video, PDF page tools, transcription and video downloads need free programs (FFmpeg, qpdf, whisper.cpp, yt-dlp) that Cascade doesn't ship. The first time a tool needs one, its window says what it is and how big, and **Download and continue** fetches it into `%LOCALAPPDATA%\Cascade\Tools` (a copy already on your PATH is used instead). Nothing else is downloaded, and none of the tools run or use memory until you open one.
  - **Your choice**: Settings > Start menu > *Tools* (`start_show_tools`) hides the button and page, and *Tools in search* (`start_search_tools`) stops tools showing in search. `cascade.exe --tool` opens the page and `cascade.exe --tool resize` (with files after it, if you like) opens a tool's window, for shortcuts and Send to.
- **Put the taskbar on any edge** (untested on Windows): Settings > Taskbar > *Position* puts it along the bottom (as before), top, left or right (`taskbar_edge`). On the top, Start, the previews, the tray flyout, Win+X and the widgets panel drop down from it. On the left or right it stands upright: Start, search (a round button), your apps and widgets stack from the top, and the tray, status icons and clock (the time over a short date) stack at the bottom; the music widget is its album art over the play button, and the stats and network speeds get shorter. Everything opens beside it, tooltips run out sideways, the line under a running app moves to the side nearest the screen's edge, and auto-hide waits at that edge. Maximised windows, snapping and the desktop icons keep clear of it on any edge, with Explorer as the shell and in shell mode. *Position on other screens* (`taskbar_screen_edge`, *Same* by default) puts the other screens' taskbars on another edge.
- **Snapping on vertical (portrait) monitors**: in shell mode, a screen that's taller than it's wide is now split top and bottom instead of into thin left and right strips, as Windows does there. Dragging a window to a side edge snaps it to the top or bottom half (whichever end of the edge the pointer is nearer), the bottom edge gives the bottom half, the corners still give quarters and the top still maximises. The snap layouts that drop down from the top are drawn tall on such a screen and stack their parts (top and bottom halves, thirds one above another, and so on). Win+Left and Win+Right give the top and bottom halves there (and carry on to the next screen past the end), Win+Up and Win+Down step between them, Up from the top half maximises and Down from the bottom half puts the window back. Win+Shift+Left or Right moves a snapped half to the same half of the other screen, so a left half on a wide monitor becomes the top half of a portrait one and back. Each screen is judged on its own, so mixed setups work, and the preview's gap follows the screen's scaling.
- **Snapping is animated**: a snapped window now glides into its place instead of jumping there, whether it's dropped on an edge, a corner or a snap layout, or moved with Win+arrows (held down, it turns smoothly from one place to the next), Win+Shift+arrows or Win+Down back to where it was. While you drag, the preview grows out of the window, glides from zone to zone and fades away when you leave them, and the snap layouts drop down and fade in with their parts lighting up gently. Settings > Personalisation > *Snap animation* (or `snap_animation = false`) turns it off, and so does Windows' own *Animation effects* setting. Windows that shape themselves, run as admin, are very big or are wobbling just snap as before.

**Fixed**
- **Wobbly windows didn't wobble** (untested on Windows): dragging Cascade Settings (or the snip editor) by its title bar never wobbled, because Cascade only listened for other apps' windows being dragged. It does now. Apps that cut their window to a plain rectangle (some that draw their own title bar) were skipped as if they had an odd shape; they wobble now and get their rectangle back after. `cascade.log` now says the first time a window wobbles, and why when one is left alone ("wobbly windows: ..."). Wobbly windows is still off until you switch it on in Settings > Motion (or Features).
- **Minimising faded instead of going into the taskbar, and restoring flickered** (untested on Windows): with Windows' own *Animate windows when minimising and maximising* on, Windows played its own animation instead of Cascade's, which without Explorer is a fade where the window is (and only sometimes). While Cascade's minimise animation is on, it now switches Windows' own one off for the session and puts it back when you turn Cascade's off or close Cascade (your saved Windows setting is never changed, so signing out always brings it back). Windows' maximise animation goes with it while Cascade's is on. Restoring a window from the taskbar could also show one black frame as it landed, because many apps (browsers, Electron apps) show blank for a moment as they come back. Now a still of the landing picture stays over the window until it has drawn itself, then fades away.
- **Liquid Glass showing black**: the taskbar, dock and tray glass could stay black, and a menu's glass could show a window that was no longer there. The glass's copy of the screen was kept up to date only where Windows said something changed, and a new copy's first picture (often black) was used as is. So the glass under panels that came up early showed that first picture until what was behind them changed. Now the copy is the whole screen every time, it waits for a real first picture, what's behind each panel is worked out afresh when it comes up (and again every quarter second while the screen changes), and glass with nothing known behind it shows the panel over the screen instead of black. `cascade.log` now says which graphics card copies the screen and whether its first copy looked empty, and notes any panel whose drawing never reached the glass.
- **Files: the white squares behind folders are really gone** (untested on Windows): folders with a preview of what's inside could still sit on a white square in Large icons, on a selected or hovered tile and in the details pane. The earlier fix only caught a preview that was a solid white box. The real cause was that Windows can hand a folder's preview over with its see-through corners still holding white, marked in a way Cascade took as "draw this white". Cascade now checks how each picture's see-through parts are stored and reads it the right way, for every icon and thumbnail in Files, the dock and Start.
- **Files: no more white boxes**: the search box no longer turns white when you right-click in Files, and folders no longer get a white box behind them in the list.
- **Liquid Glass bends what's under it again**: with *Blur* off in Settings > Appearance, Liquid Glass quietly turned into a clear, flat panel with a blue wash and a white outline, and the glass that bends the apps underneath never started. Liquid Glass with *Refraction* on is now always glass, whatever *Blur* says (Blur still decides for Acrylic), and the Refraction switch shows with Blur off. The glass itself has no blue tint now, bends further in from its edge, and has a fine lit edge instead of a white outline. `cascade.log` now says "liquid glass: on" when it's running, as well as why when it can't.

## 2026-11-30

**Fixed**
- **"Open with" still stuck in the top-left corner** (shell mode, build 322): the earlier fix tried to move Windows' "How do you want to open this file?" box, but that box sits in one of Windows' special screen layers, which only Explorer places, and Cascade can't reliably see it to move it. Without Explorer, Cascade now shows its own **Open with** menu instead, centred over the window you opened the file from. You get it for a file nothing is set to open (in Files, on the desktop or anywhere else), for *Open with > Choose another app*, and for Photos' *Open with*. It lists the apps Windows suggests for the file, with the rest under **More apps**. **Always use for .ext files** makes your pick the type's app from now on (the way Settings > Default apps does), and **Look for another app on this PC** lets you pick any program. With Explorer as the shell, Windows' own box is used as before. `cascade.log` has an "open with:" line for each file opened this way.

## 2026-11-29

**New**
- **Uninstall from the Start menu**: right-click an app in Start (pinned or All apps) and choose **Uninstall**. After a confirmation Cascade runs the app's own uninstaller (Windows asks for permission if it needs it) or, for Store apps, removes the package, instead of just opening Windows' Installed apps page. The entry only shows for apps Cascade can match to an uninstaller (not Windows' own apps, frameworks or Cascade); the Start list is read again once the app is gone, and `cascade.log` has an "apps:" line.
- **Default apps in Settings**: Settings > Apps > Default apps has *Default app for a file type*: pick a kind of file (text, pictures, video, music, archives, web and code), see the app it opens with now, and pick another from the apps Windows lists for it. Cascade writes the choice the way Windows' own Settings does and checks that Windows took it; if Windows turned it down the old app is put back and Cascade says so (`cascade.log` has "defaults:" lines). It doesn't need the Settings app, so it works in shell mode.

**Changed**
- **Disk usage is now Disk viewer**: in Start, on the taskbar, in its window's title, in Settings > System > Storage and in Files' *Open in Disk viewer* (under More). Pins, shortcuts and `--disk` keep working as before.
- **Files, layered surfaces (trial)**: Files now has depth. Each part of the window has its own tone, furthest back to nearest: the tab row and status bar (sunken), the navigation pane and details pane (backdrop), the list (raised), and the active tab, address row and command bar (on top), with a hairline between the pane and the list and a soft shadow under the command bar. Works in dark and light; text, icons and the toolbar's two-tone icons are as before. Settings > Apps > *Layered surfaces in apps* (or `app_layers = false`) goes back to Explorer's flat colours; it applies when you come back to the Files window.
- **Layered surfaces in all of Cascade's apps (trial)**: the depth Files got now applies to Settings, Disk viewer, Photo viewer, Calculator, Notepad, Paint, Clock, Camera, Media Player, Sound Recorder, the snip editor and the lighting app. Same tones as Files (sunken, backdrop, raised, on top): the title bar, side and status bars sit furthest back, the window is the backdrop, cards and panels are raised, and toolbars sit on top. Settings > Apps > *Layered surfaces in apps* (`app_layers = false`, which also reads the old `files_layers`) turns it off for all of them; an app picks it up the next time it opens. Files keeps its own light and dark layers as before.
- **Files, closer to Explorer**: icons are asked of Windows at the size they're drawn (and on screen pixel for pixel), so they're sharp and not shrunk from a big picture; This PC shows Explorer's tiles (drive icon, name, usage bar and free space, under "Devices and drives"); the command bar's icons keep Windows' two-tone colours when they can be used; the tab row is plain grey instead of tinted with the wallpaper.
- **Files, folder previews**: in Large icons a folder with pictures or videos inside now shows a peek of them on its icon, as Explorer does. The plain folder icon shows first and the preview replaces it once Windows has made it (kept for the session, so scrolling stays smooth).
- **Files shows other apps' thumbnails**: any file type something has given Explorer a thumbnail for (like OpenOSV Extras' covers for .osv clips) now gets that thumbnail in Large icons and in the details pane, through the same Windows path Explorer uses, and a type with its own icon handler gets each file's own icon in Details. Wide or tall thumbnails keep their shape instead of being squashed square, and the details pane shows a thumbnail bigger than an icon, as Explorer's preview does.

- **Disk usage scans faster**: folders are listed in big batches with only the details the scan needs (no 8.3 short names), an SSD or network share is read with up to 16 folders at once (a hard drive stays at 8), and the scanning threads hardly wait on each other or on the window. The Map view's scan, which read one folder at a time, now uses the same many-at-once walk. With instant search on, opening a folder (or Expand) is instant instead of a pass over every file on the drive each time.

**Fixed**
- **Restoring a window from the taskbar showed it twice**: clicking a minimised app's button put a copy of the window in the top-left corner while its picture grew out of the button, and a maximised window then grew a second time, from its normal size to full screen. Windows moves a window that's restored off the screen back onto it, so hiding it there while the picture flew didn't work. Now the window stays minimised while its picture grows out of the button and is restored right where the picture lands (maximised windows land maximised), so there's only ever one. A second click while it's on its way does nothing more. Applies to the taskbar button, its window previews, the switcher and Task view.
- **Disk viewer, the scanning spinners turn smoothly**: they used to move only when the scan finished reading a folder, so on a busy disk they stood still and jumped. They now turn on a timer of their own (about 60 times a second) whatever the scan is doing; the rows take in what the scan has found a few times a second, the window no longer holds the tree while it draws (so the scan isn't kept waiting), and the scan's threads run just below the window's, so a fast scan can't take the time the window needs.
- **Disk viewer, a click on a folder's arrow sometimes did nothing**: the spot that counted as the arrow was off by the panel's edge and ended at the arrow's middle, so a click on its right half only picked the row. The whole arrow (with a little room round it) counts now, and it's the press that opens or closes the folder, on the rows as they were drawn, so a folder moving as sizes climb during a scan can't make the click land on another one.
- **Disk usage, the scanning spinner is a spinner again**: over folder icons it had collapsed to a black dot (its angle lost its precision), and now turns as it should.
- **Run with PowerShell is one click away**: a file's menu no longer hides Run with PowerShell, Run as administrator, Edit, Merge and Install under More options, so .ps1, .bat, .cmd, .vbs, .reg and .ini files keep their verbs at the top level.
- **Disk usage, deleting something no longer starts over**: it comes out of the tree (or map) where it is, with its size, files and folders taken off every folder above it, and the folder you're in, what's open and how far it's scrolled all stay. If Windows doesn't delete it (cancelled, in use), it stays.
- **Disk usage, a quick second click on a folder's arrow** no longer closes it again: Windows counted it as a double-click, which undid the first click.
- **Can't type in a list's filter box**: the *Type to filter* box at the top of a long list (Uninstall an app, Startup apps, Default app for a file type and the other long pickers) now takes typing as soon as the list opens. Keys reached the menu but were never turned into letters, so the box stayed empty; arrows, Enter, Esc and Backspace kept working. Typing a letter to jump to an item in a shorter menu works now too.
- **Dragging files in Files**: a drag that started in Files couldn't be dropped anywhere in Files itself (the pointer said no all over the window), so files couldn't be dragged into a folder. Drags now work the way Explorer's do: drop on a folder or drive in the list, a place in the navigation pane (a pinned folder, a drive, Recycle Bin) or a part of the path in the address bar, or on the list's empty space for the open folder. Windows' own drop handling does the work, so it moves on the same drive and copies to another, Ctrl copies, Shift moves, Alt makes shortcuts, dragging in with the right mouse button asks what to do, and name clashes and progress get Windows' usual boxes. What's dragged shows as a picture under the pointer, the folder it would go into lights up, and the list scrolls when you drag near its top or bottom. Moving files to the folder they're already in, or a folder into itself, says no instead of trying. Ctrl+drag now works on a picked item (it used to unpick it), and pressing one of several picked items leaves just that one picked when you let go without dragging, as in Explorer.
- **"Open with" box stuck in the top-left corner** (shell mode): without Explorer, Windows puts its "How do you want to open this file?" box at the top-left of the screen with nearly all of it off the edge, so only "Just once" showed. Giving it the Files window as its owner (the earlier fix) doesn't change where Windows puts it. Cascade now watches for the box and moves it to the middle of the screen you were working on whenever it comes up (or grows, with "More apps") off the screen, wherever it was opened from. Once you drag it yourself it stays where you put it. `cascade.log` has an "open with:" line each time it's moved.

## 2026-11-28

**New**
- **Paint, a pasted picture can be resized**: it has handles on its corners and sides before it's put down (corners keep its shape, hold Shift to stretch it any way); drag it to move it, Enter or a click elsewhere puts it down scaled to its new size.
- **Paint has a new icon**: a brush and a swoosh of colour, in the flat style of the other apps.
- **Files looks like File Explorer**: Explorer's own colours, measured from it, in dark and light (following Windows' app mode, and changing with it), with Mica's wallpaper tint behind the tabs while the window's in front. Explorer's tabs (the one in front joins the bar under it), the address bar (the place's icon, a "..." for the start of a long path, Search *folder*), the command bar (greyed when there's nothing to cut, copy or paste, and **Details** at the right for the details pane), Segoe UI Variable at Explorer's sizes, the navigation pane with pins on pinned folders, This PC's drives under it (its arrow folds them away), rows and columns as Explorer spaces them with the sort arrow over the column's title, and the status bar across the bottom with Details and Large icons buttons. Menus in Files are light in light mode too. The TreeSize-style bars behind folder sizes are gone (the sizes stay).
- **Liquid Glass, real refraction, on the GPU**: with Liquid Glass and Refraction on, panels are now real glass instead of a blur with a drawn edge. What's behind a panel is bent inward by its curved rim (worked out from the panel's rounded shape with Snell's law, red a little further than blue), softened a little more towards the rim, and lit where the curve catches the light, and it follows whatever moves behind it, live. It's drawn on the graphics card from Windows' own copy of the screen (Desktop Duplication), which leaves the glass out of the copy, so the glass never sees itself; the panel's own icons and tint are taken back out of the copy, so it doesn't see those either. Screenshots and screen sharing show the panels without the glass (their tint and icons over what's behind). It needs Windows 10 2004 or later and falls back to the old blur on anything that can't do it (a turned screen, a lost graphics driver, no Direct3D 11); `cascade.log` has "liquid glass:" lines saying why.
- **Photos can edit**: right-click > *Edit...* (or press **E**) opens the picture in an editor with a pen, highlighter, eraser, **crop** and **rotate** (R); *Save* writes over the file, *Save copy* makes a new one, and closing asks about unsaved changes. The picture in Photos shows the edited version when you come back to it.
- **Files, Group by in icon views**: groups now show their headings (and counts) over the tiles in Extra large to Small icons, as in Details, and the arrow keys move between groups.
- **A file's menu is shorter**: the everyday commands (Open, Open with, Cut, Copy, Rename, Delete, Properties...) stay, and what other apps add (7-Zip, WinRAR, Resize, Share...) is under **More options**.
- **Uninstall an app** has an icon beside each entry: Store apps, drivers, runtimes, games and everything else each have their own.

**Lighter**
- **Pen tablet driver at rest**: with *Pen tablet* on and no tablet plugged in, Cascade opened every HID device on the PC every 3 seconds to look for one, which was most of the CPU it used at idle (about 0.6% of a core, all day). It now waits for Windows to say a device was plugged in, and looks once a minute besides.
- **Super drag no longer watches every mouse move**: its mouse hook was in all the time, so every movement of the mouse anywhere (a thousand or more a second with a gaming mouse) went through Cascade first. The hook now goes in only while the Win key is held, and stays in while an admin window is in front (Cascade can't see Win then). Dragging works as before.
- **Animations stop drawing sooner**: the notch's size and corners, the Alt+Tab ring and the widget cards kept drawing frames until they were within a few thousandths of a pixel of where they were going, about a third of every move's frames with nothing visibly changing. They now stop within a tenth of a pixel, so opening and closing the notch draws roughly 35% fewer frames; fades and slides stop a little sooner too.

**Fixed**
- **Clipped icons**: icons drawn from Windows' icon font (Camera's video and mode buttons, round buttons in other Cascade apps) were cut off at the edges because the clip box was smaller than the glyph. They now draw whole.
- **Start, newly added apps missing**: the app list came only from Windows' Apps folder, which can lag well behind the Start Menu folders, even after a restart. Start now also reads the shortcuts in both Start Menu\Programs folders (yours and `C:\ProgramData\Microsoft\Windows\Start Menu\Programs`) directly, and the list is read again every time Start opens instead of at most every 5 minutes.
- **Screen recording countdown**: the ring around the countdown jumped about instead of shrinking (it was drawn in degrees where radians were expected). It now runs down smoothly from twelve o'clock.
- **Clicks still going to the desktop, now everywhere** (shell mode, build 280): putting the desktop icons back under apps placed them *under the window just above the desktop*; when that window is an always-on-top one (a console's hidden window is), Windows puts them at the top of the ordinary windows instead, over every app, and build 280 did that on every move of the pointer, so apps and Cascade's Settings couldn't be clicked. The icons are now only ever sent to the very bottom with the desktop put under them, and their window no longer belongs to the desktop's (Windows keeps such a window over its owner by rules of its own).
- **Clicks going to the desktop instead of an app** (shell mode): the desktop icons' see-through window could end up over other windows, so clicking an app drew a selection box on the desktop and the app never got the focus. The icons now go back under every app as soon as the desktop or they move in the order, or the pointer passes over an app they cover, and a click that lands on them that way brings the app to the front instead. `cascade.log` names the app they were over.
- **Pasting a picture into Paint**: pictures are put on the clipboard as a plain 24-bit picture (as most programs expect) instead of a 32-bit one with an alpha channel, which Paint can show blank.
- **Photos, Open with**: right-click > Open with... did nothing; it now opens Windows' list of apps.
- **Open with for an unknown file type** (Files): the "How do you want to open this file?" box comes up over the Files window instead of in a corner of the screen.
- **Camera**: choosing another Quality could freeze the preview, because the new reader started before the old one had let go of the camera. It now waits for it.
- **Files, view settings lost** (such as Downloads grouped by Date modified): Files windows overwrote each other's saved settings with their own old copy. Each now changes only its own entry in the file.

## 2026-11-27

**Fixed**
- **Restoring a maximised window from the taskbar**: it showed for a moment at the top right, small, before growing to fill the screen. It now comes back out of sight like the others and is maximised as its picture lands, and the animation's picture stays hidden until its first frame is placed.
- **Files, columns**: they always fill the row. Dragging an edge makes the column wider and the next one narrower (the others stay put) instead of pushing everything to the right off the window, and shrinking the window shrinks the columns in proportion, each down to a minimum, so Size is never cut off. (Widths are kept as shares of the row, so earlier saved widths are reset.)
- **Snip over Cascade's own apps** (Files and the like): if the snip loses the front in its first moments it takes it back instead of closing, and `cascade.log` says when and to whom it lost it.
- **Tablet buttons**: keys the pen's and the pad's buttons press are now sent with their scan codes as well, as a real keyboard's, which apps and drawing programs that read them need. `cascade.log` now has a line for each button press ("tablet: button pressed, doing ...") and for any key or click Windows refuses, to find out what's left if they still don't act.
- **Liquid Glass, closer to Apple's** (as in liqui.design's tab bar): a lighter wash (it was a grey slab), a fine rim that outlines the whole panel and is brightest at the two curved corners, and a fainter sheen.
- **Liquid Glass, the rim**: it was a thick white outline all the way round, which made the panels read as bordered slabs. It's now a fine edge that is bright only where the glass curves into the light (the top left and bottom right) with a faint outline between, and the grey wash and sheen are lighter, so the page shows through.

## 2026-11-26

**New**
- **Camera settings**: a gear button opens a menu with the picture's size (Quality: every size the camera offers, up to 4K, or Automatic), the self-timer's length (off, 3, 5 or 10 seconds; the timer button steps through them too), a rule-of-thirds grid, mirroring, and photos as PNG or smaller JPEG files.
- **Uninstall an app, reworked** (Settings > Apps): the list shows who made each app and how big it is, Store apps are marked, and it's one column that scrolls with the filter box (hundreds of apps no longer spill into three columns). Components Windows won't let you remove aren't listed, installers that say "install" are turned into uninstalls, and Cascade tells you when the app is gone.
- **Startup apps** stay open after a switch, so several can be turned on or off in one go.

- **Files, a View menu like Explorer's**: Extra large, Large, Medium and Small icons or Details, Group by, **Compact view** (tighter rows), and Show: **Navigation pane** (hide the sidebar), **Details pane**, **File name extensions** and Hidden items.
- **Files, the Details pane** (View > Show, or Alt+Shift+P): a big picture of what's selected (a thumbnail for pictures and videos) with its type, size, date and where it is; with several selected, how many and how big; with none, the folder.
- **Files, the arrows in the address bar**: click the arrow after any part of the path to see the folders inside it and jump to one (the drives, for This PC).
- **Files, history**: right-click Back or Forward for the places they'd go, and pick one to jump straight there.
- **Files, undo and redo**: Ctrl+Z takes back a rename or a new folder or file, Ctrl+Y does it again. *Invert selection* is in More.

**Fixed**
- **Win+Shift+S and Print Screen over any app** (shell mode): the snip's shortcuts are now taken by Cascade's keyboard watcher as well as registered with Windows, so they open the snip whichever app is in front (Discord, Opera, Steam, Claude...) and whatever else has claimed them. If it still doesn't open, `cascade.log` says why ("snip: ..." lines).

## 2026-11-23

**New**
- **Files remembers**: each folder keeps how you left it (details or icons, what it's sorted by and which way, Group by), as Explorer does, so Downloads grouped by date modified is still grouped the next time you open it. Hidden items and the columns' widths are kept too.
- **Widgets, edit mode**: cards glide to their new places as you move them, and the + and - buttons are gone: drag the dot on a card's top left corner to make it bigger or smaller.
- **Taskbar**: an app with two or more windows open shows a long dash and a short one after it under its icon, as Windows does; one window is still a single dash.
- **Menu animation** (Settings > Personalisation): Cascade's menus, in Files and everywhere, can open at once instead of fading in.
- **Screenshots and recordings in the Notifications card**: the preview that pops up when a snip or recording is saved now stays in the widgets panel's Notifications card too (click it to open the file).

- **Files, hotkeys**: Ctrl+wheel (and Ctrl plus and minus) change the size of icons, going from Details to Icons and back; Ctrl+Shift+1 to 4 pick extra large to small icons and Ctrl+Shift+6 Details, as in Explorer; Ctrl+1 to 9 jump to a tab; Ctrl+R and F5 refresh, Ctrl+E search, Alt+D the address, Alt+Enter properties, Ctrl+D delete, Esc clears the selection and Ctrl+Shift+. shows hidden items.
- **Files, a sidebar you can edit**: right-click a pinned folder to unpin it or move it up or down, or to restore the usual six; *Pin to sidebar* is in the folder's background menu and in More (it pins the selected folder, or the one you're in).
- **Files, refreshing shows**: the refresh button turns, a bar runs under the command bar and the status says *Refreshing...* until the folder has loaded.
- **Paint**: Ctrl+V pastes a picture from the clipboard as a piece you drag into place (Enter puts it down, Esc drops it), Ctrl+C copies the picture, and a new menu at the end of the bar has *Resize canvas* (cut off or add white, or stretch the picture), rotate and flip, and clear. The Fill tool is a bucket, with a drop of the colour you're using. [ and ] change the pen size; Ctrl plus, minus and 0 zoom.

- **Menus, more room and more colour**: rows are tighter, and a list too long for the screen (a file's menu with all the shell's extras) runs on into a second and third column instead of scrolling a tall strip. The usual commands (Open, Copy, Paste, Delete, Rename, Refresh, Properties, New, Pin, Sort, View...) have an icon, each in a colour of its own: red for what removes, green for what makes, blue for the clipboard, amber for edits and info.
- **The theme previews** (Settings > Personalisation) show Cascade's own taskbar in each material over a desktop with a window behind it, so frosted and clear glass can be told apart, instead of coloured blobs.

- **One accent colour** (Settings > Personalisation): the second palette is gone. The colour picked is Cascade's accent and Windows' own too (highlights, buttons and links in its windows); the first dot still follows Windows' colour and leaves it as it is.

- **Liquid Glass, reworked** to look like Apple's: a light blur you can still see the page through (it was clear and sharp, and read as a dark flat panel), a cool light wash so white text reads, a lens round the whole edge that bends and smears what's outside it (softened first, so print and edges don't turn up as stray bits inside the glass), and a thicker, brighter rim with a glow inside it. The preview shows it.

**Fixed**
- **A snip over an app that keeps the front**: the snip bar and the preview card now take the top of the always-on-top windows even when the app in front won't give up focus (an administrator's, a game, a video), and the snip asks Windows and the admin helper for the front too. `cascade.log` now says what a snip opened over and whether it got the front, to track down any app it still can't.
- **A flicker when restoring a window from the taskbar**: the window showed in its place for a moment before the animation grew it out of its button; it now comes back out of sight and is put in place as the animation lands. (Windows that were maximised still flash.)

## 2026-11-22

**New**
- **Quick Share, built in** (Settings > Bluetooth & devices > Quick Share): send files to Android phones and PCs nearby and take what they send, over your Wi-Fi, with no app of Google's. This PC shows up in a phone's Quick Share list; when something comes, a card says who it's from and what, with the PIN to match on their screen, Accept or Decline, then how far it's got and Open or Show in folder (links open, texts are copied and saved). To send: **Share with Quick Share** in right-click menus (and Send to), the new **Share** button in Files, Quick Share in Start, or Settings; a window lists what's nearby (Cascade wakes phones with a Bluetooth advert), shows the PIN and sends. Name, where files go, and asking or accepting at once can be set. The first time, Windows asks to let Cascade through its firewall: allow it on private networks.
- **The tablet's own buttons** (Settings > Bluetooth & devices > Tablet buttons): each of the 12 set to a shortcut (ctrl+z, space, shift held...), a right or middle click, or the eraser while it's held; Settings shows which one you're pressing. The pen's buttons can press a shortcut too.
- **Win+arrows, as Windows 11 has them** (shell mode): left and right halves (on to the next screen past the edge), up from a half to its top quarter and then maximised, down to the bottom quarter and then back where it was; Win+Shift+Left/Right moves a window to the next screen, Win+Shift+Up makes it as tall as the screen. Taken by Cascade's own keyboard hook, so they work even when Windows won't hand the shortcuts over.
- **Press and hold to right-click** can be turned off for the pen (Windows' gesture: holding the pen still right-clicks).
- **Pressure graph and test pad for the pen tablet** (Settings > Bluetooth & devices > Pen tablet): drag the curve's points for where the pen starts drawing, how soft or firm it feels and how hard a full press is, with a dot showing your pen live; draw on the pad to try it. The tablet's settings only show while the built-in driver is on.
- **Disk Usage as a tree**, as TreeSize shows it (the map's still there, Tree / Map at the top): open folders to see what's in them, biggest first, each with its size, files, folders, a bar for its share of the folder above, and when it last changed; loose files together as "[n Files]". Without the file index the tree fills in as it's worked out: folders appear as they're found and their sizes climb.
- **Snap layouts**: drag a window to the top of the screen and Windows 11's layouts drop down (halves, thirds, two thirds and one, a wide middle, a half and two quarters, quarters); let go over a part to put it there.
- **Screenshots pop up as a preview** in the corner, as recordings do (Edit opens the editor, Folder, Copy, Delete), instead of the whole editor every time.
- **Own icons for Cascade's apps**: Files, Photos, Calculator, Camera, Notepad, Clock, Media Player, Sound Recorder, Paint, Disk Usage, Lighting, Snip and Settings each have their own, in Start and on the taskbar (they were Cascade's logo or Windows' stock pictures). Snip is its own app on the taskbar and in Start too.
- **Check for updates** (Settings > Updates): looks first and says what it found; Update now appears once there's a newer build.
- **Any accent colour**: the + after the palette opens a colour picker.
- **Profile picture** (Settings > Start menu): a picture for Start's account button; your Windows account's picture until you pick one.
- **Files**: the path as parts to click (This PC › C: › Users ›...; click the bar to type one), columns that drag wider or narrower, **Group by** type, date modified or size (View), and phones and cameras plugged in listed in the sidebar, as Explorer does.
- **Wobbly windows settings**: how much they wobble and how quickly they settle.

**Improved**
- **Settings in Windows 11's look**: the wallpaper blurred and darkened behind it as Windows' Mica is, plain cards with a hairline edge, no glow or gradients. Pages that repeated each other are one now: Appearance is part of Personalisation, Screens of Display, About of System; the auto ducker is in Sound, the default apps in Apps, battery saver in Power & battery, Windows Update in Updates; one sidebar in Windows' order. Settings that a switch brings in grow open instead of popping in.
- **Liquid Glass is clear glass now**: no blur and no white haze (it was foggy), a fine rim instead of the white border, and a stronger lens bending what's around each edge, its colours split.
- **The Start menu's acrylic** is as see-through as the taskbar's.
- **Start's search learns**: what you open for a search comes first next time ("vs", then Visual Studio Code). Something that's both a setting and a command (Device Manager) is listed once, and settings, commands and files show their own icons.

**Fixed**
- **Files: the Name column couldn't be widened** (its edge was the one that didn't drag), and nothing showed a column's edge could be dragged: every edge drags now, with the resize pointer over it.
- **Disk Usage's tree works like a tool**: it reads folders on several threads at once, level by level, so every folder's size climbs together (it read one folder at a time, the rest showing nothing); folders still being worked out spin; a toolbar (Rescan, Stop, Expand one to three levels, Show in Files); click a column's title to order by it; clear blue bars whatever the accent; each size on a bar beside its name, as TreeSize has it; bold top folders, every other row shaded; lines from each open folder to what's in it, and Windows' own folder and document icons.
- **Cascade's app icons are the things themselves**: a folder, a picture, a calculator, a camera, a page, a clock, a play button, a microphone, a palette, a bulb, scissors, a gear, in flat colours, with no plate behind each and no gradients.
- **No animation when a window came back** from the taskbar: Windows doesn't animate a restore for its shell, so Cascade always does now, the window waiting until its picture has grown out of the button.
- **Wobbly windows didn't work on some apps** (browsers, Electron and WinUI apps, which draw on the GPU) **and had a black border** (Windows' invisible resize frame, printed black): the window's hidden another way that works for every app, and its picture is cut to what's seen of it, with round corners.
- **Lighting looked pasted into Settings**: it sits on the same backdrop now, with Settings' cards.
- **Gradients in Settings**: the backdrop is Windows' grey with only a hint of the wallpaper, and the theme samples are plain.
- **The pen was always pressed**: the driver took the pen's resting pressure from OpenTabletDriver's figure, and pens rest differently. It learns each pen's rest as it comes into reach, and has a threshold before it draws (with a little give, so it doesn't flicker).
- **Wobbly windows tore**: each piece of the window was bent as a slanted rectangle, which can't meet its neighbours; they're bent as triangles that share their edges.
- **No minimise animation for Cascade's own windows** (Settings, Files...), and none when restoring: the restore flew to where the window was parked off screen.
- **Cascade Snip not opening**: a snip that ended without tidying up blocked every one after it; that's cleared now, and the log says when one is refused.
- **Files**: the address and search boxes showed a box inside a box.

## 2026-11-21

**New**
- **Windows' everyday apps, Cascade's way** (in Start, and for text, music and video in shell mode, where the Store versions can't run): **Calculator** (Standard and Scientific, the answer as you type, history, the keyboard), **Camera** (photos to Camera Roll, video with the microphone's sound, switch cameras, mirror, self-timer), **Notepad** (open, save, word wrap, zoom, line and column), **Clock** (timers with rings, stopwatch with laps, alarms, world clock), **Media Player** (video and music, seek, volume, the folder as a playlist, repeat, fullscreen), **Sound Recorder** (the microphone to WAV with a level meter, play, show, delete) and **Paint** (pencil, brush, eraser, fill, picker, lines, rectangles, ellipses, palette, sizes, undo, zoom, PNG and JPEG). Each is its own app on the taskbar, with its own icon.
- **Minimise animation** (Settings > Personalisation > Windows): windows fly into their taskbar button when minimised and back out when restored, drawn from their own live picture, wherever Windows doesn't animate it itself. In shell mode Windows' own animation now gets to finish before a minimised window is tidied off the screen (it was cut short).
- **Wobbly windows** (Settings > Personalisation > Windows, off to start with): a window you drag bends like jelly, the part you hold following the pointer and the rest catching up, and wobbles as it settles. Works with super drag too.
- **A built-in pen tablet driver** (Settings > Bluetooth & devices > Pen tablet): 10moon, Vinsa and their relatives (USB 08F2:6811 and 0B57:902E) switched into tablet mode and read directly, as their own driver does, handed to Windows as a real pen (pressure in drawing apps) or as a mouse. Screen, proportions, left-handed, pressure firmness and the pen's two buttons can be set.
- **Recording with Cascade Snip**: a 3, 2, 1 countdown first (Esc cancels, click starts now), a new bar in Snip's look (a pulsing dot, the time, Stop; drag it anywhere) and, once saved, a preview card at the bottom right as Snip & Sketch's: the last frame, its length and size, Play, Folder, Copy and Delete.
- **Widgets' edit mode** (the pencil on the panel): each card made smaller or bigger and its corners rounded, square or round; every card drags into place, Notifications too.
- **Files, more like Explorer**: no separate title bar (the window's buttons sit in the tab row, drag by its empty part), Explorer's command bar (New, then Cut, Copy, Paste, Rename and Delete as icons, Sort, View, More), Windows' coloured icons in the sidebar, drive bars that turn red when nearly full, **folder sizes** in the Size column with TreeSize-style bars (at once from the instant-search index, else added up in the background), and its own icon on the taskbar (Photos and Disk Usage too).

**Improved**
- **Liquid Glass, visibly**: the web recipe's white tint, a shine along every edge (lit at the top left and bottom right), the light in the curved edge always drawn (the taskbar meets the screen's edge, where bending has nothing to show), a stronger sheen.
- **Settings look the part**: the accent glowing in behind the page, the open page lit in the sidebar, an icon by each page's title, cards with a light along their top and the accent along their edge under the pointer, headings marked with the accent.
- **The snip editor** is drawn as the rest of Cascade: icon buttons, round colour swatches, hover fades, a shadow round the snip.
- **Lighting is part of Cascade's settings**: Settings > Personalisation > Lighting (Lighting in Start opens it there too), no separate window. It keeps its first look (profiles and devices down the side, Lighting / Layout / Devices / Settings along the top), and now every button, toggle, slider, swatch and row lights up under the pointer and when pressed; toggles slide, selections glide, tabs slide in, and the live preview glows like the real LEDs. A narrow settings window widens to fit it.
- **OpenRGB sets itself up**: the first time Lighting opens it gets OpenRGB (with a progress bar), unpacks it, starts it and connects, and devices appear as OpenRGB finds them. It stays connected, reconnects if OpenRGB restarts, and says plainly what's wrong if it can't, with Try again and Use my own OpenRGB.
- **Administrator rights in one step**: turning them on installs the PawnIO driver (if it isn't there), sets OpenRGB to start with the rights and restarts it, all under one Windows permission prompt.

**Fixed**
- **The settings window smeared after opening Lighting**: widening it for Lighting moved it left each time and its new size never reached it (the black strip and leftover toggles on the right).
- **Snip editor: marks could be drawn over the toolbar**; they start below it now and stay on the snip.
- **Lighting couldn't find OpenRGB**: nothing fetched it unless Get OpenRGB was clicked, a dropped download failed without saying why, and Lighting stopped waiting for OpenRGB after ten seconds. Downloads now resume from scratch up to three times, are checked for size, and every step goes to `cascade.log`.

## 2026-11-20

**New**
- **Files**: Cascade's own file manager, so folders open with no Explorer at all: tabs, an address and search box, folders and drives in a sidebar, details or icons with thumbnails, rename in place, the shell's own menus, copy, cut, paste, delete, drag and drop, live updates, Explorer's shortcuts. In Start, on Win+E and for every folder in shell mode.
- **Photos**: a picture viewer for shell mode (where Windows' Photos can't open): zoom, pan, the folder's other pictures, rotate and save, fullscreen, delete, copy, set as wallpaper.
- **Instant file search** (Settings > Start menu): Start and Files find any file on your drives as you type, read straight from the drives' file tables and kept current from their change journals.
- **Disk Usage**: what's taking the space, as a map you can click into, with the biggest items listed.
- **Debloat** (Settings): switches for telemetry, Copilot, Recall, ads and suggestions, web search, feedback prompts, typing data, activity history, Edge in the background and update sharing. Every one can be turned back off; nothing is uninstalled.
- **Lighting**: RGB for every brand in one place, instead of iCUE, Synapse, G Hub, Armoury Crate, RGB Fusion and NGENUITY. Profiles (each can come on by itself while a program is in front), effect layers stacked over each other (Static, Gradient, Spectrum, Rainbow wave, Spiral, Colour shift, Pulse, Wave, Visor, Rain, Marquee, Sequential, Twinkle, Strobe, Heartbeat, Fire, Plasma, Temperature (CPU or graphics card), Audio visualiser and pulse, Screen ambience, Type key and Type ripple), each over chosen devices with its own colours, speed, size, direction, opacity and blend; a live preview; a layout canvas so effects run across all your devices as one, with fans as rings; each device's own hardware modes, saved to it if you like; fan and strip LED counts; off while the PC is locked. It drives the hardware through OpenRGB (free and open source, fetched for you), running out of sight. In Start, and Settings > Bluetooth & devices.
- **Liquid Glass, as the web makes it**: a light blur, a soft sheen from the top left, a rim of inset lines, and **Refraction** back: the edge bends what's around it like a lens (24 px of rim, up to 30 px of bend, falling off as the web recipe's displacement map does). Turn it off in Settings > Appearance for a drawn edge that costs nothing.

**Fixed**
- **Updates failing with "try again later"**: after an earlier update, a Cascade process still running from the previous copy (cascade.old.exe) kept that file locked, so the next update couldn't move the running exe aside. It now uses a fresh name when the old one is busy, tries the download three times, says which step failed, and writes why to `cascade.log`.
- **Super drag didn't move maximised windows or admin apps**: a maximised window now comes out of maximise under the pointer and follows it, and windows running as administrator (Task Manager and the like) move through Cascade's helper, which has the rights to. Cascade's own Settings window drags too.

## 2026-11-19

**New**
- **Windows' settings, in full**: every page goes as deep as Windows' own Settings app. **Network & internet**: each adapter's details, its IP (automatic, or an address, mask and gateway you set), DNS servers (or a provider such as Cloudflare or Quad9) and DNS over HTTPS; Wi-Fi properties, metered connection, the proxy, network reset. **Sound**: each device's own volume, balance, mute, format (sample rate and bit depth), default and default for calls, turning devices off and on; mono audio; what happens to other sounds during calls. **Power**: hibernate, energy saver, the power and sleep buttons and the lid. **Time & language**: set the time and time zone automatically, 24-hour clock, short date, first day of the week. **Privacy & security**: advertising ID, launch tracking, tailored experiences and ten more app permissions. **System**: your account, Storage Sense, clipboard history, Remote Desktop, environment variables, System Restore, advanced startup, reset this PC. **Personalisation**: lock screen picture, file extensions, hidden files. Changes only an administrator may make ask for permission, as Windows does.
- **New pages**: **Bluetooth & devices** (remove paired devices; the mouse's primary button, speed, precision, wheel, inactive-window scrolling and double-click speed; keyboard repeat, cursor blink, access-key underlines), **Gaming** (Game Mode, Game Bar, background recording, each app's GPU, hardware-accelerated GPU scheduling, windowed-game optimisations, variable refresh rate, Auto HDR) and **Accessibility** (text and pointer size, text cursor, animations, scrollbars, notification time, high contrast, Sticky / Filter / Toggle keys and the Shift-five-times shortcut).
- **Priority** (Settings > General): Cascade runs at High priority by default, out of Windows' efficiency mode, kept in memory under a game, and ahead on the GPU, so the taskbar never lags behind a busy app.
- **The desktop mirrors the Desktop folder**: icons are read straight from your Desktop folder and the public one (hidden files as Explorer is set to show them), and follow renames, new and deleted files, sizes and dates as they happen.

**Fixed**
- **Maximised windows going under the taskbar** (shell mode): when something resets a screen's work area (a game changing the resolution, a screen waking, a scale change), the taskbar's space is put back within a couple of seconds, and windows maximised meanwhile are fitted above it.
- **Apps couldn't be clicked after switching to shell mode with them open**: the desktop's icon layer came up over every open window and took their clicks. It now always stays under apps.
- **Dragging a selection on the desktop was choppy**: only what changed is redrawn, not every screen's worth of pixels.
- **Lag spikes**: the Open box (Change wallpaper, choosing an app), setting the wallpaper, a file's right-click menu and its commands, pasting, and anything that asks for administrator permission now run off Cascade's window thread, so the taskbar never stalls with them.

## 2026-11-18 (later)

**New**
- **The desktop's menu, as Windows 11's**: View (show icons, and which of This PC, your user folder, Network, the Recycle Bin and Control Panel are on the desktop), Sort by, Refresh, Paste, Paste shortcut, New (folder, shortcut, text document, ready to name), Display settings, Personalise, the wallpaper, Open in Terminal, Task Manager.
- **Arrange your screens** (Settings > Display): drag them to where they sit on your desk (they snap together), click one to choose it, and Identify shows each one's number.
- **Mobile hotspot, in full** (Settings > Network & Bluetooth): its name and password, band, security, which connection it shares, power saving, and the devices connected.
- **Known networks**: forget a Wi-Fi network Windows remembers.
- **Appearance, made over**: two themes, **Acrylic** and a rebuilt **Liquid Glass** that's drawn rather than simulated (gradients painted once per pane size, nothing read from the screen, so it costs what Acrylic does). The other themes, the colour/hue/intensity controls and Refraction are gone; a config naming an old theme gets Acrylic.
- **Accent colour, as Windows does it**: your Windows accent by default (followed when it changes), or one of Windows' own palette, picked from a grid of colour dots; *Accent colour on the glass* tints the glass with it. The glass itself is neutral grey: no more purple tone.
- **Notch over fullscreen apps** (Settings > General): the notch stays on top of games and fullscreen apps while the taskbar still hides.
- **Auto ducker, picked not typed**: choose the app that ducks and the apps that go down from a list of the apps with sound (or *Every other app*), and set how loud counts as sound (-60 to -10 dB).
- **Scrolling** through the Notifications and Clipboard cards in the widgets panel.
- **Animations**: shell mode's desktops slide from one to the next, to the side you're going; minimised windows shrink into their taskbar button (shell mode) and the button dips as it takes them in; window previews rise in from the taskbar and glide from app to app; the snip bar drops in.
- **Task View's desktops** show your wallpaper with little windows on it (title bars, shadows, icons), in bigger boxes.

**Snipping**
- Every snip starts on **Rectangle**.
- A snip is **really copied** to the clipboard now (it was put there after its window had closed, which Windows refuses), and the notch says so.
- No more **flicker** while dragging out a rectangle: each frame is drawn off screen and put up in one go.
- A proper bar: icons and labels in groups, the picked ones in the accent colour, a hint underneath, and a selection with handles and its size.

**Fixed**
- Right-clicking the desktop showed Cascade's menu instead of the desktop's (or the icon's own); Cascade's menu now only comes up on the taskbar and the notch.
- Deleting desktop icons did nothing: Delete (and the menu's Delete) now sends them to the Recycle Bin.
- The desktop showed everything under Desktop in File Explorer's sidebar (Libraries, Linux, a linked phone, two Control Panels...): now only what Explorer's desktop shows.
- Cascade's snip editor didn't show on the taskbar.
- **Cascade hiding while Claude uses the computer** (or under any see-through, click-through overlay): an overlay over the whole screen is no longer taken for a fullscreen app.
- **The taskbar not coming up with Start over a fullscreen app**: it's brought over the app now.
- **"Windows wouldn't share" the clipboard history**: Cascade brings its menu forward and asks again, and if Windows still says no, shows its own history of what was copied while it ran.
- **Picking a branch to update from** no longer offers to install it straight away: the choice is kept, and *Update now* installs it when you want.

## 2026-11-18

**New**
- **Settings, rebuilt** after Windows 11's: bigger and resizable, a sidebar with an icon for each page in two groups (Cascade, Windows) that scrolls, roomier cards with group headings, Windows-style buttons, drop-downs and On/Off toggles. And it moves: pages slide in, the sidebar's marker glides to the page, scrolling eases, toggles slide, hovers fade.
- **Menus, Cascade's own** everywhere (taskbar, desktop, a file's menu, every picker): animated, scrolling, with a filter box for long lists (the installed apps) and keyboard control; pickers drop down from their box.
- **Desktop**: drag to select icons, Ctrl/Shift+click, Delete, F2 rename, Ctrl+A/C/X/V, arrows, F5, the menu key; Paste on the desktop's menu; one menu for several selected icons.
- **Power plan** picker (Power & battery).
- **Update from a branch** (Settings > Updates > Update from).

**Fixed**
- Desktop icons coming up over apps (and staying there): they now stay just above the wallpaper whatever happens.
- The busy cursor over Wallpaper Engine's wallpaper.
- Power mode not changing on a High performance or Ultimate plan: picking a mode moves to Balanced first, the only plan Windows applies modes on.

## 2026-11-17

**New**
- **Shell mode (experimental)**: Settings > General > *Run as the Windows shell*. From your next sign-in Windows starts Cascade in Explorer's place, so the Windows taskbar and Start menu are never made at all, where until now Cascade hid the one and kept the Win key from the other. Cascade then does the shell's jobs itself: the desktop and wallpaper, the space under the taskbar, the tray, the programs that start with Windows, the keyboard's volume and media keys, new notifications in the notch, and the shortcuts Explorer answered (Win+E, Win+R, Win+D, Win+M, Win+I, Win+L, Win+S, Win+arrows to snap, Win+Shift+arrows to change screen, Win+1 to 9 for the taskbar's apps, Win+Shift+S, Ctrl+Esc). A small guard process starts Cascade again if it ever goes away, and turns shell mode off and brings Explorer back if Cascade fails three times in a row. The first sign-in is a trial: a box asks whether to keep it, and no answer within two minutes brings Explorer back. `cascade.exe --shell-off` (from Task Manager's *Run new task*) is the way out if anything goes wrong. *Quit to Explorer* in the right-click menu hands over for the rest of the session. Off by default. Without Explorer, Store-style apps (Windows' own Settings among them) may not open, and there are no virtual desktops, quick settings or desktop icons: see the README's *Shell mode* section before turning it on.

**Updates**
- **Update from a branch**: Settings > Updates > *Update from* picks Stable or any branch, and Cascade updates itself to that branch's newest build (each branch's build is kept as a pre-release), so testing a branch no longer means downloading an exe.

**Shell mode: as if Explorer never existed**
- **Windows' settings on Cascade's pages**: Display, Sound, Network & Bluetooth, Personalisation, Apps, Power & battery, Time & language, Privacy & access and System, in Cascade's Settings. Win+I and Settings links open them in shell mode. Includes a night light of Cascade's own.
- **Notification pop-ups** in Cascade's theme, with Do Not Disturb.
- **Desktop icons**, with each item's own shell menu, New folder, and dropping files on the desktop.
- **Snapping by dragging** to an edge or corner, with a preview.
- **Start search finds files and settings**.
- **Win+P**, **Win+Space** (and a keyboard-language taskbar widget), **Win+.** (an emoji panel), **Win+H** (dictation), and **Alt+F4 on the desktop**.
- **Controls quick toggles**: airplane mode, night light, mobile hotspot, Do Not Disturb.

**Shell mode, after its first try**
- **Wallpaper**: Cascade draws Windows' wallpaper itself (it stayed black), fitted to each screen as Windows is set to. Right-click the desktop to change the picture or how it fits. The desktop is laid out as Explorer's, so **Wallpaper Engine** and **Lively** can put their wallpaper on it.
- **Win+I froze Cascade** and opened nothing: Windows' Settings can't open without Explorer, and asking for it hung Cascade. Settings links now open the nearest classic Control Panel page straight away, and everything shell mode opens is opened without holding Cascade up.
- **Apps from the Microsoft Store**, like the Claude app, did nothing when clicked (or, run as administrator, gave an error). Cascade now tries Windows' activation, then the app's own command, then the program straight from its package; apps that only Explorer can open say so in the notch.
- **Virtual desktops of Cascade's own**: Task View's desktops, the desktops widget, Ctrl+Win+Left / Right / D / F4. (Making a desktop opened Control Panel before: that was Win+I's Settings fallback, landing late.)
- **Switching without signing out**: turning the setting on offers to switch now, closing Explorer and taking over on the spot; turning it off offers to bring Explorer back now.
- **Minimised windows** left a stub (a small title bar) along the bottom of the screen: Cascade now tells Windows it's the taskbar, and moves any stub Windows leaves anyway off the screen.
- **A busy pointer over Wallpaper Engine's wallpaper**: the desktop now sets the arrow, as Explorer's does.
- **The Snipping Tool, Cascade's own** (Windows' is a Store app): rectangle, window, full-screen and freeform snips with a delay (Win+Shift+S, Print Screen); an editor with pen, highlighter, eraser, crop, undo, copying text out of the picture, copy and save as; and **screen recording** to MP4 with the PC's sound (Win+Shift+R, Win+Alt+R).

## 2026-11-09

**New**
- **Closing a desktop from Task View**: point at a desktop in the strip and click the × in its corner. Its windows move to the desktop next to it, as Windows does, and you stay on the desktop you were on. The only desktop left has no ×.

**Fixed**
- **Super drag opening Start when Win is let go**: a drag takes a while, long enough for the key tap that keeps Start shut to be forgotten, so the release of Win now goes out with a fresh tap in front of it, the way a long lone Win hold already did. It also works with the Win-key launcher and every Win+key shortcut turned off. When a Win+click isn't taken as a drag, `cascade.log` now says why (the window's kind, admin rights, maximised...).
- **A new desktop made from Task View's +**: Task View stays open, and Cascade waits for the desktop to exist and then jumps straight back to the one you were on, instead of stepping back one desktop at a time. Windows still flashes the new desktop for a moment (it has no way to make one without going there).

## 2026-11-04

**New**
- **Phone hotspot** button in the Wi-Fi list: opens Windows' network list, where your phone's Instant Hotspot has its Connect button.
- **Seconds on the notch's clock** (Settings > Notch).

**Fixed**
- **A new desktop made from Task View's +** no longer takes you into it: you stay on the desktop you were on.
- **Switching desktops** from the desktops widget or Task View goes one step at a time, so a jump of several desktops lands where you clicked instead of stopping short.
- **Super drag**: a short Win+drag no longer counts as a lone tap of Win, so letting go of it can't open the Start menu.
- **Restoring a minimised app** from the taskbar tries again with Windows' other restore routes when the first one is ignored, instead of needing another click.

## 2026-10-30

**New**
- **Auto ducker** (Settings > General): while one app is making sound, such as Discord with your friends talking, the apps you pick (or every other app) fade down, and come back a moment after it goes quiet. Volumes you change by hand while they're down are taken as the new normal, and everything is put back when it's turned off or Cascade closes.
- **Settings search**: a box at the top of the sidebar finds settings from every page by name, description or page; a result works just like the setting on its own page, and picking a page leaves the search.
- **Battery percentage on the taskbar** (Settings > Taskbar): the charge level as a number beside the battery icon.
- **Battery time left**: click the battery's percentage in the notch (Home, or beside the media controls) to swap it for how long it will last.
- The **battery now shows in the notch's Media tab** while music is playing, not only on Home.
- **Start menu search box**: Ctrl+A selects everything you typed, then typing replaces it, Backspace or Delete clears it, and Ctrl+C / Ctrl+X copy or cut it.
- The **Widgets panel's calendar** animates: the month's title, weekdays and days come in one after another (from the side the month came from), today's circle pops, and the picked day's events slide in.

**Fixed**
- If Win+D (Show desktop) ever hides the taskbar or the notch, Cascade now notices and shows them again.

## 2026-10-28

**New**
- **Super drag**: hold Win and drag a window by any part of it, not only its title bar.
- Widgets panel: drag the cards to reorder them; a Clipboard card; it opens with the layout it had last time.

## 2026-10-27

**New**
- Task View shows a picture of each desktop and lists the apps open on one while you hover it; windows can be dragged to other desktops.
- Right-click menu: Restart Cascade, and a Full restart (force).
- Battery saver: on battery, refraction and visualizers are off and stats are read less often.
- The Calendar tab's days, events and timer animate in.
- Lighter Liquid Glass and a steadier Widgets panel.

**Fixed**
- The notch comes back if a fullscreen app's exit was never announced.
- Win key: the release is replaced after a long hold, and each Win press is logged to help track down the Start-key bug.

## 2026-10-26

**New**
- CascadeSetup.exe, a one-click installer, is attached to every release.
- Run as administrator from the menus.

**Fixed**
- A stuck Win key frees itself.

## 2026-10-25

**New**
- Search ranks what you open most often first; Cascade starts faster; a Defender exclusion can be added from Settings.

**Fixed**
- Win key without swallowing releases; the notch recovers after the PC wakes.

## 2026-10-21 and 22

**New**
- Taskbar: drag widgets and apps, a hover that lets go, a charging bolt.

**Fixed**
- Shortcuts work again; dragged apps and widgets follow the pointer; the Win key runs on its own thread.

## 2026-10-20

**New**
- A new icon (the glass C), and the Rack Suite design system.
- Animations are paced to the screen's refresh rate.

## 2026-10-19

**New**
- A Bluetooth list in Controls to connect and disconnect your devices.
- Start with Windows at sign-in, Controls without the notch, Win+drag and a calendar card.
- The visualizer listens to the app that's playing, not everything.

## 2026-10-18

**New**
- Alt+Tab in four looks, with arrow keys in every direction.
- Phone Link: your phone's music and notifications in Cascade.
- Controls: pick a Wi-Fi network; Desktops pop-up and numbered widget; GPU widget options.
- Liquid Glass with a real blur; visualizer bars on the beat.

## 2026-10-16

**New**
- Virtual desktops (Win+Tab Task View), Win+V clipboard history in Cascade's look, and your calendar's events in the notch.
- Start search does sums, unit conversions, commands and web searches.
- Controls has a volume mixer and an output picker; drop files on a taskbar app to open them with it.
- A performance pass: panels paint once and draw from a bitmap; stats are read on their own thread.

## 2026-10-12 to 15

**New**
- The Start menu: a collapsible sidebar, go-to-letter grid, smooth scrolling, a power pop-up.
- Themes that light passes through, with colour, intensity and edge; an Appearance gallery; the notch's lip and tab bar; widgets boards; refraction for clear glass; the music visualizer.
- A themed Win+X menu, Win+N and Win+A shortcuts, taskbars on every screen.
