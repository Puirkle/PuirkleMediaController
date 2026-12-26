//! The floating player: a small always-on-top window that shows any web page
//! (YouTube, a stream, anything with media), like picture-in-picture on a
//! phone. It runs as its own process (`--player [url]`) so a heavy page can
//! never stall the controller, and what it plays shows up in the controller,
//! the lyrics bar and Discord like any other media.

use std::path::PathBuf;

use tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::{Icon, ResizeDirection, WindowBuilder};
use wry::{NewWindowResponse, WebContext, WebViewBuilder};

const TITLE: &str = "Puirkle Player";

/// What the page's toolbar (or the window) asks the player to do.
enum Action {
    Home,
    Pin,
    Frame,
    Drag,
    Resize,
    State,
    Close,
    Open(String),
    /// Show or hide the window (sent by the controller on macOS and Linux).
    #[cfg_attr(windows, allow(dead_code))]
    ToggleVisible,
}

/// Where the window was and how it was set up, kept between runs.
struct Place {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    frame: bool,
    pinned: bool,
}

fn data_file(name: &str) -> PathBuf {
    crate::config::config_path().with_file_name(name)
}

fn load_place() -> Option<Place> {
    let text = std::fs::read_to_string(data_file("player_window.txt")).ok()?;
    let mut numbers = text.split_whitespace().filter_map(|n| n.parse::<i64>().ok());
    let place = Place {
        x: numbers.next()? as i32,
        y: numbers.next()? as i32,
        width: numbers.next()? as u32,
        height: numbers.next()? as u32,
        frame: numbers.next()? != 0,
        pinned: numbers.next()? != 0,
    };
    // A minimised window reports a far-away position; do not restore that.
    let sane = place.x > -10_000 && place.y > -10_000 && place.width >= 100 && place.height >= 60;
    sane.then_some(place)
}

fn save_place(place: &Place) {
    let text = format!(
        "{} {} {} {} {} {}",
        place.x, place.y, place.width, place.height, place.frame as u8, place.pinned as u8
    );
    let _ = std::fs::write(data_file("player_window.txt"), text);
}

/// Shows or hides the player if it is running (it keeps playing while
/// hidden), otherwise starts it.
#[cfg(windows)]
pub fn toggle() {
    use windows::core::{w, PCWSTR};
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, IsWindowVisible, SetForegroundWindow, ShowWindow, SW_HIDE, SW_SHOW,
    };
    unsafe {
        if let Ok(window) = FindWindowW(PCWSTR::null(), w!("Puirkle Player")) {
            if !window.is_invalid() {
                if IsWindowVisible(window).as_bool() {
                    let _ = ShowWindow(window, SW_HIDE);
                } else {
                    let _ = ShowWindow(window, SW_SHOW);
                    let _ = SetForegroundWindow(window);
                }
                return;
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).arg("--player").spawn();
    }
}

/// macOS and Linux: the controller keeps the player it started and asks it to
/// show or hide through its standard input; a closed player is started again.
#[cfg(not(windows))]
pub fn toggle() {
    use std::io::Write;
    use std::process::{Child, Command, Stdio};
    use std::sync::Mutex;
    static PLAYER: Mutex<Option<Child>> = Mutex::new(None);

    let Ok(mut player) = PLAYER.lock() else { return };
    if let Some(child) = player.as_mut() {
        if matches!(child.try_wait(), Ok(None)) {
            if let Some(stdin) = child.stdin.as_mut() {
                if stdin.write_all(b"toggle\n").and_then(|_| stdin.flush()).is_ok() {
                    return;
                }
            }
        }
    }
    *player = std::env::current_exe()
        .ok()
        .and_then(|exe| Command::new(exe).arg("--player").stdin(Stdio::piped()).spawn().ok());
}

/// macOS and Linux: listens for "toggle" from the controller (see `toggle`).
#[cfg(not(windows))]
fn listen_for_toggle(proxy: tao::event_loop::EventLoopProxy<Action>) {
    use std::io::BufRead;
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if line.trim() == "toggle" && proxy.send_event(Action::ToggleVisible).is_err() {
                break;
            }
        }
    });
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn home_html() -> String {
    let last = std::fs::read_to_string(data_file("player_last.txt")).unwrap_or_default();
    let last = last.trim();
    let resume = if last.starts_with("http") {
        format!(r#"<a class="resume" href="{0}">Continue where you left off<span>{0}</span></a>"#, escape(last))
    } else {
        String::new()
    };
    HOME.replace("<!--resume-->", &resume)
}

/// `--player [url]`: runs the floating player until its window is closed.
pub fn run(start: Option<String>) {
    let event_loop = EventLoopBuilder::<Action>::with_user_event().build();
    let saved = load_place();
    let mut pinned = saved.as_ref().is_none_or(|p| p.pinned);

    let icon = {
        let icon = crate::app_icon();
        Icon::from_rgba(icon.rgba.clone(), icon.width, icon.height).ok()
    };
    let mut builder = WindowBuilder::new()
        .with_title(TITLE)
        .with_window_icon(icon)
        .with_always_on_top(pinned)
        .with_resizable(true)
        // Small enough for a corner-of-the-screen picture-in-picture.
        .with_min_inner_size(LogicalSize::new(160.0, 96.0));
    builder = match &saved {
        Some(place) => builder
            .with_position(PhysicalPosition::new(place.x, place.y))
            .with_inner_size(PhysicalSize::new(place.width, place.height))
            .with_decorations(place.frame),
        None => builder.with_inner_size(LogicalSize::new(480.0, 300.0)),
    };
    let window = match builder.build(&event_loop) {
        Ok(window) => window,
        Err(error) => {
            eprintln!("Could not open the player window: {error}");
            return;
        }
    };

    // Its own profile folder, so sign-ins and site settings are remembered.
    let mut context = WebContext::new(Some(data_file("player_profile")));
    let from_page = event_loop.create_proxy();
    let from_popup = event_loop.create_proxy();
    let view = WebViewBuilder::new_with_web_context(&mut context)
        // Two separate scripts, so a failure in one can never stop the other.
        .with_initialization_script(ADBLOCK)
        .with_initialization_script(TOOLBAR)
        .with_initialization_script(CAPTIONS)
        .with_autoplay(true)
        .with_ipc_handler(move |request| {
            if let Some(json) = request.body().strip_prefix("captions:") {
                crate::captions::save_from_page(json);
                return;
            }
            let action = match request.body().as_str() {
                "home" => Action::Home,
                "pin" => Action::Pin,
                "frame" => Action::Frame,
                "drag" => Action::Drag,
                "resize" => Action::Resize,
                "state" => Action::State,
                "close" => Action::Close,
                _ => return,
            };
            let _ = from_page.send_event(action);
        })
        // Links that want a new window open in this one instead.
        .with_new_window_req_handler(move |url, _| {
            let _ = from_popup.send_event(Action::Open(url));
            NewWindowResponse::Deny
        })
        .with_navigation_handler(|url| {
            if url.starts_with("http") {
                let _ = std::fs::write(data_file("player_last.txt"), &url);
            }
            true
        });
    let view = match start {
        Some(url) => view.with_url(url),
        None => view.with_html(home_html()),
    };
    #[cfg(not(target_os = "linux"))]
    let view = view.build(&window);
    // Linux: the web view (WebKitGTK) goes into the window's GTK box.
    #[cfg(target_os = "linux")]
    let view = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        match window.default_vbox() {
            Some(vbox) => view.build_gtk(vbox),
            None => {
                eprintln!("Could not start the web view: the window has no GTK box");
                return;
            }
        }
    };
    #[cfg(not(windows))]
    listen_for_toggle(event_loop.create_proxy());
    let view = match view {
        Ok(view) => view,
        Err(error) => {
            eprintln!("Could not start the web view: {error}");
            return;
        }
    };

    event_loop.run(move |event, _, flow| {
        // Wake once a second to follow the screen-sharing setting.
        *flow = ControlFlow::WaitUntil(std::time::Instant::now() + std::time::Duration::from_secs(1));
        crate::capture::refresh(crate::capture::Role::Player);
        let mut close = false;
        match event {
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => close = true,
            Event::UserEvent(action) => match action {
                Action::Home => {
                    let _ = view.load_html(&home_html());
                }
                Action::Open(url) => {
                    let _ = view.load_url(&url);
                }
                Action::Pin => {
                    pinned = !pinned;
                    window.set_always_on_top(pinned);
                }
                Action::Frame => window.set_decorations(!window.is_decorated()),
                Action::Drag => {
                    let _ = window.drag_window();
                }
                Action::Resize => {
                    let _ = window.drag_resize_window(ResizeDirection::SouthEast);
                }
                Action::State => {}
                Action::ToggleVisible => {
                    let show = !window.is_visible();
                    window.set_visible(show);
                    if show {
                        window.set_focus();
                    }
                }
                Action::Close => close = true,
            },
            _ => return,
        }
        if close {
            if let Ok(position) = window.outer_position() {
                let size = window.inner_size();
                save_place(&Place {
                    x: position.x,
                    y: position.y,
                    width: size.width,
                    height: size.height,
                    frame: window.is_decorated(),
                    pinned,
                });
            }
            *flow = ControlFlow::Exit;
            return;
        }
        // Keep the toolbar's pin and frame buttons showing the real state.
        let state = format!(
            "window.__puirkleState&&window.__puirkleState({pinned},{})",
            window.is_decorated()
        );
        let _ = view.evaluate_script(&state);
    });
}

/// The start page: an address box and a few places to go.
const HOME: &str = r##"<!doctype html>
<html><head><meta charset="utf-8"><title>Puirkle Player</title>
<style>
  html,body{height:100%;margin:0}
  body{background:#14151a;color:#f2f2f5;font:14px "Segoe UI",sans-serif;display:flex;
       flex-direction:column;align-items:center;justify-content:center;gap:14px;padding:16px;box-sizing:border-box}
  h1{font-size:15px;font-weight:600;margin:0;color:#b9bbc6}
  form{width:100%;max-width:520px;display:flex}
  input{flex:1;min-width:0;padding:9px 14px;border-radius:999px;border:1px solid #3a3c48;background:#1e2028;
        color:inherit;font:inherit;outline:none}
  input:focus{border-color:#7c8cff}
  .tiles{display:flex;flex-wrap:wrap;gap:8px;justify-content:center;max-width:520px}
  .tiles a{padding:7px 14px;border-radius:999px;background:#23252f;color:inherit;text-decoration:none;font-size:13px}
  .tiles a:hover{background:#7c8cff;color:#fff}
  .resume{max-width:520px;width:100%;box-sizing:border-box;padding:9px 14px;border-radius:12px;background:#1e2028;
          color:inherit;text-decoration:none;font-size:13px}
  .resume span{display:block;color:#8a8c99;font-size:11px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
  p{margin:0;color:#6f7180;font-size:11px;text-align:center}
</style></head>
<body>
  <h1>Open anything, keep it on screen</h1>
  <form id="go"><input id="q" placeholder="Paste a link or search YouTube" autofocus></form>
  <!--resume-->
  <div class="tiles">
    <a href="https://www.youtube.com/">YouTube</a>
    <a href="https://music.youtube.com/">YouTube Music</a>
    <a href="https://www.twitch.tv/">Twitch</a>
    <a href="https://soundcloud.com/">SoundCloud</a>
    <a href="https://www.bilibili.com/">Bilibili</a>
    <a href="https://vimeo.com/">Vimeo</a>
  </div>
  <p>Move the mouse over this window to show the toolbar.</p>
<script>
  document.getElementById('go').addEventListener('submit', function (e) {
    e.preventDefault();
    var text = document.getElementById('q').value.trim();
    if (!text) return;
    var link = /^https?:\/\//i.test(text) ? text
      : (/^[^\s]+\.[^\s]+$/.test(text) ? 'https://' + text
      : 'https://www.youtube.com/results?search_query=' + encodeURIComponent(text));
    location.href = link;
  });
</script>
</body></html>"##;

/// Runs on every page: a toolbar that appears whenever the mouse moves over
/// the window (like a video player's controls) and hides when it rests, plus
/// the "fill the window with the video" switch. Styles go through a
/// constructable stylesheet inside a closed shadow root, so pages can neither
/// restyle it nor block it with a strict content policy.
const TOOLBAR: &str = r##"(function () {
  if (window.top !== window || window.__puirkleBar) return;
  window.__puirkleBar = true;
  var send = function (m) { try { window.ipc.postMessage(m); } catch (e) {} };

  var CSS =
    '.bar{position:fixed;top:8px;left:50%;width:min(780px,calc(100vw - 16px));box-sizing:border-box;' +
    'display:flex;align-items:center;gap:3px;padding:5px;border-radius:14px;' +
    'background:rgba(18,19,24,.93);border:1px solid rgba(255,255,255,.12);box-shadow:0 8px 28px rgba(0,0,0,.5);' +
    'color:#fff;font:13px "Segoe UI",sans-serif;cursor:move;user-select:none;pointer-events:auto;' +
    'transform:translate(-50%,-170%);opacity:0;transition:transform .18s ease,opacity .18s ease}' +
    '.bar.show{transform:translate(-50%,0);opacity:1}' +
    '.bar.tiny{width:auto}' +
    '.btn{all:unset;box-sizing:border-box;height:32px;min-width:32px;padding:0 8px;border-radius:9px;display:flex;' +
    'align-items:center;justify-content:center;gap:6px;cursor:pointer;color:#e8e9ef;white-space:nowrap;flex:none;' +
    'font:13px "Segoe UI",sans-serif}' +
    '.btn:hover{background:rgba(255,255,255,.14);color:#fff}' +
    '.btn.on{background:rgba(124,140,255,.32);color:#fff}' +
    '.btn.on:hover{background:rgba(124,140,255,.45)}' +
    '.btn.close:hover{background:#e5484d;color:#fff}' +
    '.ic{font:16px "Segoe UI Symbol","Segoe UI Emoji","Segoe UI",sans-serif;line-height:1}' +
    '.tx{display:none}' +
    '.bar.wide .btn:not(.nav) .tx,.bar.xwide .tx{display:inline}' +
    '.sep{width:1px;height:20px;background:rgba(255,255,255,.15);flex:none;margin:0 3px}' +
    '.addr{all:unset;box-sizing:border-box;flex:1 1 200px;min-width:0;height:32px;padding:0 12px;border-radius:9px;' +
    'background:rgba(255,255,255,.08);color:#fff;font:13px "Segoe UI",sans-serif;cursor:text;text-align:left}' +
    '.addr::placeholder{color:rgba(255,255,255,.45)}' +
    '.addr:focus{background:rgba(255,255,255,.14);box-shadow:0 0 0 2px rgba(124,140,255,.65)}' +
    '.bar.narrow .opt{display:none}' +
    '.bar.tiny .addr,.bar.tiny .sep{display:none}' +
    '.grip{position:fixed;right:0;bottom:0;width:18px;height:18px;cursor:nwse-resize;pointer-events:auto;' +
    'background:linear-gradient(135deg,transparent 50%,rgba(255,255,255,.6) 50%);opacity:0;transition:opacity .16s}' +
    '.grip.show{opacity:1}';

  function go(text) {
    text = text.trim();
    if (!text) return;
    location.href = /^https?:\/\//i.test(text) ? text
      : (/^[^\s]+\.[^\s]+$/.test(text) ? 'https://' + text
      : 'https://www.youtube.com/results?search_query=' + encodeURIComponent(text));
  }

  function build() {
    var host = document.createElement('div');
    host.style.cssText = 'position:fixed;top:0;left:0;width:0;height:0;z-index:2147483647;pointer-events:none';
    var root = host.attachShadow({ mode: 'closed' });
    var sheet = new CSSStyleSheet();
    sheet.replaceSync(CSS);
    root.adoptedStyleSheets = [sheet];

    var bar = document.createElement('div');
    bar.className = 'bar';
    var buttons = {};
    function button(name, icon, text, title, action, extra) {
      var b = document.createElement('button');
      b.className = 'btn' + (extra ? ' ' + extra : '');
      b.title = title;
      var ic = document.createElement('span');
      ic.className = 'ic';
      ic.textContent = icon;
      var tx = document.createElement('span');
      tx.className = 'tx';
      tx.textContent = text;
      b.appendChild(ic);
      b.appendChild(tx);
      b.addEventListener('mousedown', function (e) { e.stopPropagation(); });
      b.addEventListener('click', function (e) { e.stopPropagation(); action(); });
      buttons[name] = b;
      bar.appendChild(b);
    }
    function separator() {
      var s = document.createElement('div');
      s.className = 'sep';
      bar.appendChild(s);
    }

    button('home', '⌂', 'Home', 'Home page', function () { send('home'); }, 'nav');
    button('back', '←', 'Back', 'Go back', function () { history.back(); }, 'nav');
    button('reload', '↻', 'Reload', 'Reload this page', function () { location.reload(); }, 'nav opt');
    separator();

    var address = document.createElement('input');
    address.className = 'addr';
    address.placeholder = 'Paste a link or search YouTube';
    ['keydown', 'keyup', 'keypress', 'mousedown'].forEach(function (type) {
      address.addEventListener(type, function (e) {
        e.stopPropagation();
        if (type === 'keydown' && e.key === 'Enter') go(address.value);
        if (type === 'keydown' && e.key === 'Escape') address.blur();
      });
    });
    bar.appendChild(address);
    separator();

    button('fill', '⤢', 'Fit video', 'Fill the whole window with the video', toggleFill);
    button('shield', '🛡', 'Ad block', 'Block ads on this site (on/off)', function () {
      try {
        var off = localStorage.getItem('puirkleAdblock') === 'off';
        localStorage.setItem('puirkleAdblock', off ? 'on' : 'off');
      } catch (e) {}
      location.reload();
    });
    button('pin', '📌', 'On top', 'Keep the player above other windows', function () { send('pin'); });
    button('frame', '▭', 'Frame', 'Show or hide the window frame', function () { send('frame'); }, 'opt');
    button('close', '✕', 'Close', 'Close the player', function () { send('close'); }, 'close');

    // Dragging the bar's background moves the window (handy with the frame hidden).
    bar.addEventListener('mousedown', function (e) { if (e.button === 0) send('drag'); });

    // A corner grip to resize the window when the frame is hidden.
    var grip = document.createElement('div');
    grip.className = 'grip';
    grip.title = 'Resize';
    grip.addEventListener('mousedown', function (e) { e.preventDefault(); e.stopPropagation(); send('resize'); });

    root.appendChild(bar);
    root.appendChild(grip);
    document.documentElement.appendChild(host);

    // Labels when there is room; fewer buttons when the window is narrow.
    function fit() {
      var w = innerWidth;
      // Names on the toggles first; the arrows explain themselves.
      bar.classList.toggle('wide', w >= 640);
      bar.classList.toggle('xwide', w >= 1000);
      bar.classList.toggle('narrow', w < 430);
      bar.classList.toggle('tiny', w < 300);
    }
    fit();
    window.addEventListener('resize', fit);

    // Show on mouse movement, hide when the mouse rests or leaves.
    var hideTimer = 0;
    var overBar = false;
    var lastMove = 0;
    function hide() {
      if (overBar || root.activeElement === address) return;
      bar.classList.remove('show');
    }
    function show(ms) {
      clearTimeout(hideTimer);
      if (root.activeElement !== address && /^https?:/.test(location.href)) address.value = location.href;
      bar.classList.add('show');
      hideTimer = setTimeout(hide, ms || 2500);
    }
    bar.addEventListener('mouseenter', function () { overBar = true; clearTimeout(hideTimer); bar.classList.add('show'); });
    bar.addEventListener('mouseleave', function () { overBar = false; hideTimer = setTimeout(hide, 1200); });
    address.addEventListener('blur', function () { hideTimer = setTimeout(hide, 1200); });
    window.addEventListener('mousemove', function (e) {
      grip.classList.toggle('show', e.clientX > innerWidth - 40 && e.clientY > innerHeight - 40);
      var now = Date.now();
      if (now - lastMove < 150 && bar.classList.contains('show')) return;
      lastMove = now;
      show();
    }, true);
    document.documentElement.addEventListener('mouseleave', function () {
      clearTimeout(hideTimer);
      hideTimer = setTimeout(hide, 500);
      grip.classList.remove('show');
    });
    // Show it briefly on every page so it is easy to discover.
    show(3500);

    // Keep the bar last in the page so nothing added later covers it.
    setInterval(function () {
      if (host.parentNode !== document.documentElement || host.nextSibling) document.documentElement.appendChild(host);
    }, 2000);

    window.__puirkleState = function (pinned, framed) {
      buttons.pin.classList.toggle('on', !!pinned);
      buttons.frame.classList.toggle('on', !!framed);
    };
    var adsOn = true;
    try { adsOn = localStorage.getItem('puirkleAdblock') !== 'off'; } catch (e) {}
    buttons.shield.classList.toggle('on', adsOn);
    send('state');

    // ---- fill the window with the video ----
    var filled = false;
    var fillSheet = null;
    function styles() {
      if (fillSheet) return;
      fillSheet = new CSSStyleSheet();
      fillSheet.replaceSync(
        '.puirkle-fill{position:fixed!important;left:0!important;top:0!important;right:0!important;bottom:0!important;' +
        'width:100vw!important;height:100vh!important;max-width:none!important;max-height:none!important;' +
        'min-width:0!important;min-height:0!important;margin:0!important;padding:0!important;border:0!important;' +
        'z-index:2147483646!important;background:#000!important;object-fit:contain!important;transform:none!important}' +
        '.puirkle-fill video{width:100%!important;height:100%!important;left:0!important;top:0!important;' +
        'object-fit:contain!important}' +
        '.puirkle-flat{transform:none!important;contain:none!important;filter:none!important;perspective:none!important;' +
        'will-change:auto!important;z-index:auto!important;backdrop-filter:none!important}' +
        'html.puirkle-filled,html.puirkle-filled body{overflow:hidden!important}');
      document.adoptedStyleSheets = Array.prototype.concat.call(document.adoptedStyleSheets, [fillSheet]);
    }
    function biggest(selector) {
      var best = null, area = 0;
      document.querySelectorAll(selector).forEach(function (el) {
        var r = el.getBoundingClientRect();
        if (r.width * r.height > area) { area = r.width * r.height; best = el; }
      });
      return best;
    }
    function clearFill() {
      document.querySelectorAll('.puirkle-fill,.puirkle-flat').forEach(function (el) {
        el.classList.remove('puirkle-fill', 'puirkle-flat');
      });
      document.documentElement.classList.remove('puirkle-filled');
    }
    function toggleFill() {
      filled = !filled;
      clearFill();
      buttons.fill.classList.remove('on');
      if (!filled) { window.dispatchEvent(new Event('resize')); return; }
      var video = biggest('video');
      var target = video
        ? (video.closest('.html5-video-player,.video-js,.jwplayer,.plyr,.bpx-player-container,' +
                         '.video-player__container,[data-a-target="video-player"]') || video)
        : biggest('iframe');
      if (!target) { filled = false; return; }
      styles();
      target.classList.add('puirkle-fill');
      for (var el = target.parentElement; el && el !== document.documentElement; el = el.parentElement) {
        el.classList.add('puirkle-flat');
      }
      document.documentElement.classList.add('puirkle-filled');
      buttons.fill.classList.add('on');
      window.dispatchEvent(new Event('resize'));
    }
  }

  var wait = setInterval(function () {
    if (!document.documentElement) return;
    clearInterval(wait);
    try { build(); } catch (e) { console.error('Puirkle toolbar', e); }
  }, 50);
})();"##;

/// A base ad blocker, in the spirit of Brave's: it drops network requests to a
/// built-in list of ad and tracker hosts, strips ad scripts/frames/images as
/// the page adds them, hides common ad containers, and auto-skips YouTube video
/// ads. It is not the full Brave engine (no community filter lists), but it
/// stops the large majority of ads. Runs before the page's own scripts.
const ADBLOCK: &str = r##"(function () {
  if (window.top !== window || window.__puirkleAds) return;
  window.__puirkleAds = true;
  try { if (localStorage.getItem('puirkleAdblock') === 'off') return; } catch (e) {}

  var BLOCK = ['doubleclick.net','googlesyndication.com','googleadservices.com',
    'google-analytics.com','googletagmanager.com','googletagservices.com',
    'adservice.google.com','pagead2.googlesyndication.com','amazon-adsystem.com',
    'adnxs.com','rubiconproject.com','pubmatic.com','criteo.com','criteo.net',
    'taboola.com','outbrain.com','scorecardresearch.com','moatads.com','adsrvr.org',
    'casalemedia.com','openx.net','3lift.com','adform.net','smartadserver.com',
    'teads.tv','yieldmo.com','bidswitch.net','quantserve.com','zedo.com',
    'advertising.com','adroll.com','360yield.com','media.net','serving-sys.com',
    'contextweb.com','sharethrough.com','adsymptotic.com','adtechus.com',
    'mathtag.com','rlcdn.com','crwdcntrl.net','agkn.com','demdex.net'];

  function blocked(url) {
    try {
      var h = new URL(url, location.href).hostname;
      return BLOCK.some(function (b) { return h === b || h.endsWith('.' + b); });
    } catch (e) { return false; }
  }

  // Refuse ad/tracker network requests (fetch, XHR, beacons).
  var fetch0 = window.fetch;
  if (fetch0) window.fetch = function (res) {
    var url = (res && res.url) || res;
    if (typeof url === 'string' && blocked(url)) return Promise.reject(new Error('blocked by Puirkle'));
    return fetch0.apply(this, arguments);
  };
  var open0 = XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.open = function (method, url) {
    this.__blocked = typeof url === 'string' && blocked(url);
    return open0.apply(this, arguments);
  };
  var send0 = XMLHttpRequest.prototype.send;
  XMLHttpRequest.prototype.send = function () { if (!this.__blocked) return send0.apply(this, arguments); };
  if (navigator.sendBeacon) {
    var beacon0 = navigator.sendBeacon.bind(navigator);
    navigator.sendBeacon = function (url) { return blocked(url) ? true : beacon0.apply(this, arguments); };
  }

  // Strip ad scripts, frames and images as the page inserts them.
  function clean(node) {
    if (node.nodeType !== 1) return;
    var src = node.src || (node.getAttribute && node.getAttribute('src'));
    if (src && blocked(src)) node.remove();
  }
  new MutationObserver(function (list) {
    list.forEach(function (m) { Array.prototype.forEach.call(m.addedNodes, clean); });
  // Observe the document itself: at document start there is no <html> yet.
  }).observe(document, { childList: true, subtree: true });

  // Hide common ad containers and YouTube ad slots.
  // A constructable sheet needs no <head> to exist yet and is not blocked by
  // a page's content policy.
  var css = new CSSStyleSheet();
  css.replaceSync(['ytd-ad-slot-renderer','ytd-in-feed-ad-layout-renderer',
    'ytd-banner-promo-renderer','#masthead-ad','.ytd-display-ad-renderer',
    'ytd-companion-slot-renderer','ytd-promoted-sparkles-web-renderer',
    '.ytp-ad-overlay-slot','#player-ads','ins.adsbygoogle','[id^="google_ads"]',
    '[id^="div-gpt-ad"]','.ad-container','.adsbox','.ad-banner'].join(',') +
    '{display:none!important;height:0!important}');
  document.adoptedStyleSheets = Array.prototype.concat.call(document.adoptedStyleSheets, [css]);

  // YouTube: skip video ads automatically.
  if (/(^|\.)youtube\.com$|(^|\.)youtu\.be$/.test(location.hostname)) {
    setInterval(function () {
      var skip = document.querySelector('.ytp-ad-skip-button,.ytp-ad-skip-button-modern,.ytp-skip-ad-button');
      if (skip) skip.click();
      var v = document.querySelector('video');
      if (v && document.querySelector('.ad-showing,.ad-interrupting')) {
        try { v.currentTime = v.duration || 1e4; v.play(); } catch (e) {}
      }
      var x = document.querySelector('.ytp-ad-overlay-close-button,.ytp-ad-overlay-close-container');
      if (x) x.click();
    }, 500);
  }
})();"##;

/// On YouTube: hands the video's own subtitles to the app as lyrics.
///
/// YouTube's page downloads a subtitle track itself when captions are turned
/// on; this script reads what the page received. When the viewer has not
/// turned captions on, it switches on the video's first human-written track
/// through YouTube's own player (the same as pressing CC), keeps it hidden,
/// and switches it off again once the text has arrived. Auto-generated tracks
/// are ignored: for songs they are mostly guesses.
const CAPTIONS: &str = r##"(function () {
  if (window.top !== window || window.__puirkleCaps) return;
  if (!/(^|\.)youtube\.com$/.test(location.hostname)) return;
  window.__puirkleCaps = true;
  var send = function (m) { try { window.ipc.postMessage(m); } catch (e) {} };
  var sent = {}, tried = {}, ours = {};

  function player() { return document.getElementById('movie_player'); }
  function videoInfo() {
    var p = player();
    try {
      var d = p && p.getVideoData && p.getVideoData();
      if (d && d.video_id) return { id: d.video_id, title: d.title || '', author: d.author || '' };
    } catch (e) {}
    return null;
  }

  // The language the song is sung in. YouTube's auto-generated track is made
  // from the audio, so it names the spoken language; without one, guess from
  // the title's writing system.
  var base = function (code) { return String(code || '').toLowerCase().split('-')[0]; };
  function songLanguage(list, title) {
    var auto = list.filter(function (t) { return t.kind === 'asr'; })[0];
    if (auto) return base(auto.languageCode);
    if (/[\u0e00-\u0e7f]/.test(title)) return 'th';
    if (/[\u3040-\u30ff]/.test(title)) return 'ja';
    if (/[\uac00-\ud7af]/.test(title)) return 'ko';
    if (/[\u4e00-\u9fff]/.test(title)) return 'zh';
    return null;
  }
  // The written (not auto-generated) track in the song's own language.
  // Translations are not the sung words, so they are never used; with an
  // unknown language, a lone written track is taken.
  var wanted = {};
  function wantedTrack(id) {
    if (id in wanted) return wanted[id];
    var p = player();
    var response = p && p.getPlayerResponse && p.getPlayerResponse();
    if (!response || !response.videoDetails || response.videoDetails.videoId !== id) return undefined;
    var list = ((response.captions || {}).playerCaptionsTracklistRenderer || {}).captionTracks || [];
    var written = list.filter(function (t) { return t.kind !== 'asr'; });
    var lang = songLanguage(list, response.videoDetails.title || '');
    var pick = lang
      ? written.filter(function (t) { return base(t.languageCode) === lang; })[0]
      : (written.length === 1 ? written[0] : null);
    wanted[id] = pick || null;
    return wanted[id];
  }

  function fromJson3(text) {
    var out = [];
    (JSON.parse(text).events || []).forEach(function (ev) {
      if (!ev.segs || ev.tStartMs == null) return;
      var line = ev.segs.map(function (s) { return s.utf8 || ''; }).join('').replace(/\s*\n\s*/g, ' ').trim();
      if (line) out.push([ev.tStartMs / 1000, line, (ev.dDurationMs || 0) / 1000]);
    });
    return out;
  }
  function fromXml(text) {
    var out = [];
    var doc = new DOMParser().parseFromString(text, 'text/xml');
    doc.querySelectorAll('p, text').forEach(function (p) {
      var t = p.getAttribute('t');
      var time = t != null ? Number(t) / 1000 : Number(p.getAttribute('start'));
      var d = p.getAttribute('d');
      var dur = d != null ? Number(d) / 1000 : Number(p.getAttribute('dur') || 0);
      var line = (p.textContent || '').replace(/\s*\n\s*/g, ' ').trim();
      if (line && isFinite(time)) out.push([time, line, dur]);
    });
    return out;
  }

  function handle(url, text) {
    try {
      var u = new URL(url, location.href);
      if (u.pathname.indexOf('/api/timedtext') === -1 || !text) return;
      if (u.searchParams.get('kind') === 'asr') return;
      var id = u.searchParams.get('v');
      var info = videoInfo();
      if (!id || !info || info.id !== id || sent[id]) return;
      var pick = wantedTrack(id);
      if (!pick || base(u.searchParams.get('lang')) !== base(pick.languageCode)) return;
      var cues = text.trim().charAt(0) === '{' ? fromJson3(text) : fromXml(text);
      if (cues.length < 4) return;
      var lines = [];
      cues.forEach(function (c, i) {
        var last = lines[lines.length - 1];
        if (!(last && last[1] === c[1])) lines.push([c[0], c[1]]);
        // A blank after a line that ends well before the next one, so a line
        // does not stay on screen through an instrumental part.
        var end = c[0] + c[2], next = cues[i + 1];
        if (c[2] > 0 && (!next || next[0] - end > 1.5)) lines.push([end, '']);
      });
      sent[id] = true;
      send('captions:' + JSON.stringify({ id: id, title: info.title, artist: info.author,
        lang: u.searchParams.get('lang') || '', lines: lines }));
      if (ours[id]) { ours[id] = false; restore(); }
    } catch (e) {}
  }

  // Read the subtitle responses the page receives (fetch and XHR).
  var fetch0 = window.fetch;
  if (fetch0) window.fetch = function (input) {
    var url = (input && input.url) || String(input);
    var result = fetch0.apply(this, arguments);
    if (url.indexOf('/api/timedtext') !== -1) {
      result.then(function (r) { return r.clone().text(); })
            .then(function (t) { handle(url, t); })
            .catch(function () {});
    }
    return result;
  };
  var open0 = XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.open = function (method, url) {
    if (typeof url === 'string' && url.indexOf('/api/timedtext') !== -1) {
      this.addEventListener('load', function () {
        try {
          var body = this.response instanceof ArrayBuffer ? new TextDecoder().decode(this.response) : this.responseText;
          handle(url, body);
        } catch (e) {}
      });
    }
    return open0.apply(this, arguments);
  };

  // Hide YouTube's caption text while we have captions on only to read them.
  var hideSheet = null;
  function hideCaptions(hide) {
    try {
      if (!hideSheet) {
        hideSheet = new CSSStyleSheet();
        hideSheet.replaceSync('.ytp-caption-window-container{display:none!important}');
      }
      var sheets = Array.prototype.filter.call(document.adoptedStyleSheets, function (s) { return s !== hideSheet; });
      if (hide) sheets.push(hideSheet);
      document.adoptedStyleSheets = sheets;
    } catch (e) {}
  }
  function restore() {
    try { player().unloadModule('captions'); } catch (e) {}
    setTimeout(function () { hideCaptions(false); }, 300);
  }

  // When a video has human-written subtitles and the viewer has captions
  // off, switch them on through YouTube's own player so the page loads them.
  function check() {
    var info = videoInfo();
    if (!info || sent[info.id] || tried[info.id]) return;
    var p = player();
    if (!p || !p.getPlayerResponse) return;
    var pick = wantedTrack(info.id);
    if (pick === undefined) return; // the player is not ready yet
    tried[info.id] = true;
    if (!pick) return;
    var current = null;
    try { current = p.getOption('captions', 'track'); } catch (e) {}
    // Captions already on: the page loads them itself, and a viewer's own
    // choice of language is never changed.
    if (current && current.languageCode) return;
    ours[info.id] = true;
    hideCaptions(true);
    try {
      p.loadModule('captions');
      setTimeout(function () {
        // vss_id names the exact track; the language alone can pick the
        // auto-generated one.
        try {
          p.setOption('captions', 'track', { languageCode: pick.languageCode, vss_id: pick.vssId, kind: pick.kind || '' });
        } catch (e) {}
      }, 500);
    } catch (e) {}
    // Give up quietly if nothing arrives.
    setTimeout(function () { if (ours[info.id]) { ours[info.id] = false; restore(); } }, 10000);
  }
  setInterval(check, 1500);
})();"##;
