// Throwaway spike: one winit window with one wry child webview, plus an RSS
// report for the WebKit helper processes it spawns. Not part of the workspace.
use std::collections::HashMap;
use std::process::Command;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};
use wry::dpi::{LogicalPosition, LogicalSize as WryLogicalSize};
use wry::{Rect, WebViewBuilder};

fn page_seconds() -> u64 {
    std::env::var("SPIKE_SECONDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(12)
}

struct App {
    window: Option<Window>,
    webviews: Vec<wry::WebView>,
    mode: String,
    started: Instant,
    deadline: Instant,
    next_sample: Instant,
    baseline: HashMap<u32, (u64, String)>,
    self_before_kb: u64,
    reported: bool,
    dropped: bool,
    drop_at: Option<Instant>,
    report_at: Option<Instant>,
}

fn webkit_processes() -> HashMap<u32, (u64, String)> {
    let out = Command::new("ps")
        .args(["-axo", "pid=,rss=,comm="])
        .output()
        .ok();
    let mut map = HashMap::new();
    if let Some(out) = out {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            if !line.contains("com.apple.WebKit") {
                continue;
            }
            let mut fields = line.split_whitespace();
            let Some(pid) = fields.next().and_then(|v| v.parse::<u32>().ok()) else {
                continue;
            };
            let Some(rss) = fields.next().and_then(|v| v.parse::<u64>().ok()) else {
                continue;
            };
            let comm = fields.collect::<Vec<_>>().join(" ");
            map.insert(pid, (rss, comm));
        }
    }
    map
}

fn self_rss_kb() -> u64 {
    let out = Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok();
    out.and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok())
        .unwrap_or(0)
}

fn mb(kb: u64) -> f64 {
    kb as f64 / 1024.0
}

fn page_html() -> String {
    let mut html = String::from(
        "<!doctype html><html><head><meta charset=\"utf-8\"><style>\
         body{font:14px -apple-system,system-ui,sans-serif;margin:24px;color:#222}\
         .row{padding:4px;border-bottom:1px solid #eee}\
         </style></head><body><h1>wry spike</h1><div id=\"root\"></div><script>",
    );
    html.push_str(
        "const root=document.getElementById('root');\
         for(let i=0;i<20000;i++){const d=document.createElement('div');\
         d.className='row';d.textContent='row '+i+' the quick brown fox jumps over the lazy dog';\
         root.appendChild(d);}\
         let n=0;for(let i=0;i<2000000;i++)n+=i;\
         document.title='wry spike: '+root.children.length+' rows';",
    );
    html.push_str("</script></body></html>");
    html
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let window = event_loop
            .create_window(
                Window::default_attributes()
                    .with_title("wry spike")
                    .with_inner_size(LogicalSize::new(1280.0, 800.0)),
            )
            .expect("create window");
        window.focus_window();

        self.self_before_kb = self_rss_kb();
        self.baseline = webkit_processes();
        eprintln!(
            "baseline: self {:.1} MB, {} WebKit processes, {:.1} MB total",
            mb(self.self_before_kb),
            self.baseline.len(),
            mb(self.baseline.values().map(|(rss, _)| *rss).sum::<u64>())
        );
        if self.mode == "none" {
            self.window = Some(window);
            return;
        }

        let size = window.inner_size();
        let count = if self.mode == "two" { 2 } else { 1 };
        let width = size.width as f64 / count as f64;
        for index in 0..count {
            let bounds = Rect {
                position: LogicalPosition::new(width * index as f64, 0.0).into(),
                size: WryLogicalSize::new(width, size.height as f64).into(),
            };
            let mut builder = WebViewBuilder::new()
                .with_bounds(bounds)
                .with_devtools(false)
                .with_incognito(true)
                .with_accept_first_mouse(true)
                .with_permission_handler(|_| wry::PermissionResponse::Deny)
                .with_new_window_req_handler(|_url, _features| wry::NewWindowResponse::Deny)
                .with_download_started_handler(|_url, _path| false)
                .with_document_title_changed_handler(|title| eprintln!("title: {title}"))
                .with_on_page_load_handler(|event, url| {
                    let _ = event;
                    eprintln!("load: {url}");
                });
            builder = match self.mode.as_str() {
                "blank" => builder.with_html("<!doctype html><html><body>blank</body></html>"),
                "url" => builder.with_url("https://example.com"),
                _ => builder.with_html(page_html()),
            };
            self.webviews
                .push(builder.build_as_child(&window).expect("build webview"));
        }
        self.window = Some(window);
        eprintln!(
            "webviews created: {}, mode={}",
            self.webviews.len(),
            self.mode
        );
        if self.mode == "close" {
            self.drop_at = Some(Instant::now() + Duration::from_secs(10));
            self.report_at = Some(Instant::now() + Duration::from_secs(22));
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                let count = self.webviews.len().max(1);
                let width = size.width as f64 / count as f64;
                for (index, webview) in self.webviews.iter().enumerate() {
                    let _ = webview.set_bounds(Rect {
                        position: LogicalPosition::new(width * index as f64, 0.0).into(),
                        size: WryLogicalSize::new(width, size.height as f64).into(),
                    });
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.reported {
            return;
        }
        if !self.webviews.is_empty() && Instant::now() >= self.next_sample {
            let now = webkit_processes();
            let helper_kb: u64 = now
                .iter()
                .filter(|(pid, _)| !self.baseline.contains_key(pid))
                .map(|(_, (rss, _))| *rss)
                .sum();
            println!(
                "sample t={:.0}s helper_mb={:.1}",
                self.started.elapsed().as_secs_f64(),
                mb(helper_kb)
            );
            self.next_sample = Instant::now() + Duration::from_secs(5);
        }
        if self.mode == "close" && !self.dropped {
            if let Some(at) = self.drop_at {
                if Instant::now() >= at {
                    self.webviews.clear();
                    self.dropped = true;
                    eprintln!("webviews dropped");
                }
            }
        }
        let report_at = self.report_at.unwrap_or(self.deadline);
        if Instant::now() >= report_at {
            self.reported = true;
            let after = webkit_processes();
            let new: Vec<_> = after
                .iter()
                .filter(|(pid, _)| !self.baseline.contains_key(pid))
                .collect();
            let new_kb: u64 = new.iter().map(|(_, (rss, _))| *rss).sum();
            let self_kb = self_rss_kb();
            println!(
                "RESULT mode={} self_before_mb={:.1} self_after_mb={:.1} self_delta_mb={:.1} new_webkit_procs={} new_webkit_mb={:.1} total_procs={}",
                self.mode,
                mb(self.self_before_kb),
                mb(self_kb),
                mb(self_kb.saturating_sub(self.self_before_kb)),
                new.len(),
                mb(new_kb),
                after.len()
            );
            for (pid, (rss, comm)) in &new {
                println!("  pid={pid} rss_mb={:.1} {comm}", mb(*rss));
            }
            event_loop.exit();
            return;
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(report_at));
    }
}

fn main() {
    let mode = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "page".to_string());
    let event_loop = EventLoop::new().expect("event loop");
    let started = Instant::now();
    let mut app = App {
        window: None,
        webviews: Vec::new(),
        mode,
        deadline: started + Duration::from_secs(page_seconds()),
        baseline: HashMap::new(),
        self_before_kb: 0,
        reported: false,
        started,
        next_sample: started + Duration::from_secs(5),
        dropped: false,
        drop_at: None,
        report_at: None,
    };
    event_loop.run_app(&mut app).expect("run app");
    // A view still alive at exit leaves a WebContent helper orphaned; dropping it first
    // lets WebKit tear the helpers down.
    drop(app);
    std::thread::sleep(Duration::from_secs(1));
}
