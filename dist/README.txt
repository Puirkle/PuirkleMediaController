Puirkle Media Controller
========================

A small always-on-top media controller for Windows. It shows whatever media is
playing (browser, Spotify, anything), lets you control it, finds and shows
lyrics, and includes a floating web player for YouTube or any other site that
stays on top of your other windows.


How to run
----------
1. Unzip this folder anywhere (Desktop is fine).
2. Double-click "PuirkleMediaController.exe".

That's it - there is no installer. The window is draggable; drag its edges to
resize. Everything it saves (settings, lyrics timing) goes in:
    %APPDATA%\PuirkleMediaController


Requirements
------------
- Windows 10 (64-bit) or Windows 11.
- Microsoft Edge WebView2 Runtime - needed only for the floating web player.
  It is already installed on Windows 11 and on up-to-date Windows 10. If the
  player window does not open, install the free "Evergreen" runtime from:
    https://developer.microsoft.com/microsoft-edge/webview2/
  (choose "Evergreen Standalone Installer", x64)

Windows SmartScreen may warn because the app is not code-signed. Click
"More info" -> "Run anyway".


Using the controller
--------------------
- Play / pause / next / previous / repeat and volume are on the main window.
- Everything else is in the menu: click the three-line button at the top
  right, or right-click anywhere on the window. It shows big buttons for
  Player, Lyrics, Theme, On top, Settings and Back (Esc also goes back).
- Hover the lyric line to show its timing buttons (earlier / later /
  "this line starts now").


The floating player
-------------------
- Open it from the controller's menu (Player), or press Ctrl+Alt+P.
- Type a link or a YouTube search on its start page.
- Move the mouse over the player to show its toolbar: Home, Back, Reload, an
  address box, Fit video (fill the window with the video), Ad block (on/off
  for the current site), On top, Frame (show/hide the title bar) and Close.
- A base ad blocker is on by default (blocks ad/tracker hosts and auto-skips
  YouTube video ads). It is not a full ad blocker, so some ads may still show.
- Sign-ins are remembered inside the player, so you only log in to a site once.
- YouTube lyrics subtitles: when a video has its own human-written subtitles
  in the song's language, the player picks them up and the controller uses
  them as the lyrics, timed exactly to the video (auto-generated subtitles and
  translations are ignored). They are remembered, so they also show when the
  same video later plays in your normal browser.


Default hotkeys (change them on the Settings page)
--------------------------------------------------
  Play / Pause ............ Ctrl+Alt+Space
  Next .................... Ctrl+Alt+Right
  Previous ................ Ctrl+Alt+Left
  Forward 10s ............. Ctrl+Alt+Up
  Back 10s ................ Ctrl+Alt+Down
  Show / Hide ............. Ctrl+Alt+M
  Lyrics earlier .......... Ctrl+Alt+]
  Lyrics later ............ Ctrl+Alt+[
  Repeat on / off ......... Ctrl+Alt+L
  Lyric line starts now ... Ctrl+Alt+Enter
  Floating player ......... Ctrl+Alt+P


Updates
-------
The app checks for new versions now and then. When one is out, the menu
button gets a dot and the menu shows "Update": click it and the app
downloads the new version, installs it and restarts by itself. You can also
use Settings -> Updates -> "Check now", or turn automatic checks off there.


Optional features
-----------------
- Automatic lyric sync listens to the audio to line lyrics up. It is OFF by
  default. Turning it on downloads a speech model the first time (about 190 MB,
  or 575 MB for the best Thai accuracy) into the %APPDATA% folder above.
- Discord "now playing" status works out of the box while the Discord app is
  running: your profile shows what you are listening to or watching. Turn it
  off any time on the Settings page ("Show on Discord").

Nothing is sent anywhere except the lyric and model lookups the features above
make when you turn them on.
