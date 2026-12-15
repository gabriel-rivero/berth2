//! One host type for the window: a local `PtyHost` or a remote `berthd`.
//!
//! Every call the window and the core make goes through this type, so moving
//! PTY ownership out of the process changes no paint or input code. The remote
//! side answers screen reads from the parser it feeds over the attach stream
//! and sends mutations to the daemon.
//!
//! Key exports: [`SurfaceHost`].

use std::sync::Arc;

use berth_core::{
    CoreError, ErrorCode, Notification, PidInfo, ReadScope, Readback, SpawnRequest, Spawned,
    SurfaceOps,
};

use crate::attach::SurfaceClient;
use crate::engine::Backend;
use crate::{PtyHost, ScreenMeta, ScreenView};

/// What the window talks to. `Local` owns PTYs in this process; `Remote` owns
/// none and renders what the daemon streams.
pub enum SurfaceHost {
    Local(Arc<PtyHost>),
    Remote(Arc<SurfaceClient>),
}

fn remote_error(error: String) -> CoreError {
    let mut parts = error.splitn(2, ": ");
    let code = parts.next().unwrap_or_default();
    let message = parts.next().unwrap_or_default();
    let error_code = match code {
        "bad_request" => ErrorCode::BadRequest,
        "method_not_found" => ErrorCode::MethodNotFound,
        "not_found" => ErrorCode::NotFound,
        "invalid_state" => ErrorCode::InvalidState,
        "permission_denied" => ErrorCode::PermissionDenied,
        "payload_too_large" => ErrorCode::PayloadTooLarge,
        "unsupported" => ErrorCode::Unsupported,
        _ => ErrorCode::Internal,
    };
    CoreError::new(
        error_code,
        if message.is_empty() {
            code.to_string()
        } else {
            message.to_string()
        },
    )
}

impl SurfaceHost {
    pub fn local(host: PtyHost) -> Arc<Self> {
        Arc::new(Self::Local(Arc::new(host)))
    }

    pub fn remote(client: Arc<SurfaceClient>) -> Arc<Self> {
        Arc::new(Self::Remote(client))
    }

    pub fn is_remote(&self) -> bool {
        matches!(self, Self::Remote(_))
    }

    /// The restore is over: the next close must really close a surface.
    pub fn release_adoptions(&self) {
        if let Self::Remote(client) = self {
            client.release_adoptions();
        }
    }

    /// Surfaces respawned as fresh shells after a daemon crash.
    pub fn take_recovered(&self) -> Vec<String> {
        match self {
            Self::Local(_) => Vec::new(),
            Self::Remote(client) => client.take_recovered(),
        }
    }

    pub fn backend(&self) -> Backend {
        match self {
            Self::Local(host) => host.backend(),
            Self::Remote(client) => client.backend(),
        }
    }

    pub fn set_default_shell(&self, argv: Vec<String>) {
        match self {
            Self::Local(host) => host.set_default_shell(argv),
            Self::Remote(client) => client.set_default_shell(argv),
        }
    }

    pub fn set_waker(&self, waker: crate::Waker) {
        match self {
            Self::Local(host) => host.set_waker(waker),
            Self::Remote(client) => client.set_waker(waker),
        }
    }

    pub fn set_transport(&self, token: Option<String>, socket_path: Option<String>) {
        match self {
            Self::Local(host) => host.set_transport(token, socket_path),
            // Children get the automation endpoint, never the daemon's.
            Self::Remote(client) => client.set_transport(socket_path),
        }
    }

    pub fn screen_view(&self, surface_id: &str) -> Result<ScreenView, CoreError> {
        match self {
            Self::Local(host) => host.screen_view(surface_id),
            Self::Remote(client) => client.view(surface_id).map_err(remote_error),
        }
    }

    pub fn screen_meta(&self, surface_id: &str) -> Result<ScreenMeta, CoreError> {
        match self {
            Self::Local(host) => host.screen_meta(surface_id),
            Self::Remote(client) => client.meta(surface_id).map_err(remote_error),
        }
    }

    pub fn take_screen_meta_requests(&self, surface_id: &str) -> Result<ScreenMeta, CoreError> {
        match self {
            Self::Local(host) => host.take_screen_meta_requests(surface_id),
            Self::Remote(client) => client.take_meta_requests(surface_id).map_err(remote_error),
        }
    }

    pub fn take_output(&self, surface_id: &str) -> Result<String, CoreError> {
        match self {
            Self::Local(host) => host.take_output(surface_id),
            Self::Remote(client) => client.take_output(surface_id).map_err(remote_error),
        }
    }

    pub fn is_alive(&self, surface_id: &str) -> bool {
        match self {
            Self::Local(host) => host.is_alive(surface_id),
            Self::Remote(client) => client.is_alive(surface_id),
        }
    }

    pub fn set_scrollback(&self, surface_id: &str, rows: usize) -> Result<usize, CoreError> {
        match self {
            Self::Local(host) => host.set_scrollback(surface_id, rows),
            Self::Remote(client) => client
                .set_scrollback(surface_id, rows)
                .map_err(remote_error),
        }
    }

    pub fn reset_scrollback(&self, surface_id: &str) -> Result<(), CoreError> {
        match self {
            Self::Local(host) => host.reset_scrollback(surface_id),
            Self::Remote(client) => client.reset_scrollback(surface_id).map_err(remote_error),
        }
    }

    pub fn scrollback_lines(&self, surface_id: &str) -> Result<Vec<String>, CoreError> {
        match self {
            Self::Local(host) => host.scrollback_lines(surface_id),
            Self::Remote(client) => client.scrollback_lines(surface_id).map_err(remote_error),
        }
    }

    pub fn line_text(&self, surface_id: &str, row: u16) -> Result<String, CoreError> {
        match self {
            Self::Local(host) => host.line_text(surface_id, row),
            Self::Remote(client) => client.line_text(surface_id, row).map_err(remote_error),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn contents_between(
        &self,
        surface_id: &str,
        start_row: u16,
        start_col: u16,
        end_row: u16,
        end_col: u16,
    ) -> Result<String, CoreError> {
        match self {
            Self::Local(host) => {
                host.contents_between(surface_id, start_row, start_col, end_row, end_col)
            }
            Self::Remote(client) => client
                .contents_between(surface_id, start_row, start_col, end_row, end_col)
                .map_err(remote_error),
        }
    }

    pub fn prompt_lines(&self, surface_id: &str) -> Result<Vec<usize>, CoreError> {
        match self {
            Self::Local(host) => host.prompt_lines(surface_id),
            Self::Remote(client) => client.prompt_lines(surface_id).map_err(remote_error),
        }
    }

    pub fn prompt_mark_at(
        &self,
        surface_id: &str,
        line: usize,
    ) -> Result<Option<crate::prompt::PromptMark>, CoreError> {
        match self {
            Self::Local(host) => host.prompt_mark_at(surface_id, line),
            Self::Remote(client) => client
                .prompt_mark_at(surface_id, line)
                .map_err(remote_error),
        }
    }

    pub fn has_prompt_marks(&self, surface_id: &str) -> Result<bool, CoreError> {
        match self {
            Self::Local(host) => host.has_prompt_marks(surface_id),
            Self::Remote(client) => Ok(client.has_prompt_marks(surface_id)),
        }
    }

    pub fn is_focus_reporting(&self, surface_id: &str) -> Result<bool, CoreError> {
        match self {
            Self::Local(host) => host.is_focus_reporting(surface_id),
            Self::Remote(client) => client.is_focus_reporting(surface_id).map_err(remote_error),
        }
    }

    pub fn send_bytes(&self, surface_id: &str, bytes: &[u8]) -> Result<(), CoreError> {
        match self {
            Self::Local(host) => host.send_bytes(surface_id, bytes),
            Self::Remote(client) => client.send_bytes(surface_id, bytes).map_err(remote_error),
        }
    }

    pub fn send_key_event(
        &self,
        surface_id: &str,
        input: &crate::keys::KeyInput<'_>,
    ) -> Result<(), CoreError> {
        match self {
            Self::Local(host) => host.send_key_event(surface_id, input),
            Self::Remote(client) => client
                .send_key_event(surface_id, input)
                .map_err(remote_error),
        }
    }
}

impl SurfaceOps for SurfaceHost {
    fn spawn(&self, req: SpawnRequest) -> Result<Spawned, CoreError> {
        match self {
            Self::Local(host) => host.spawn(req),
            Self::Remote(client) => client.spawn_surface(req).map_err(remote_error),
        }
    }

    fn send_text(&self, surface_id: &str, text: &str) -> Result<(), CoreError> {
        match self {
            Self::Local(host) => host.send_text(surface_id, text),
            Self::Remote(client) => client
                .write(surface_id, text.as_bytes())
                .map_err(remote_error),
        }
    }

    fn send_key(&self, surface_id: &str, key: &str, mods: &[String]) -> Result<(), CoreError> {
        match self {
            Self::Local(host) => host.send_key(surface_id, key, mods),
            Self::Remote(client) => client.send_key(surface_id, key, mods).map_err(remote_error),
        }
    }

    fn read_text(
        &self,
        surface_id: &str,
        scope: ReadScope,
        max_bytes: usize,
    ) -> Result<Readback, CoreError> {
        match self {
            Self::Local(host) => host.read_text(surface_id, scope, max_bytes),
            Self::Remote(client) => client
                .read_scoped(surface_id, scope, max_bytes)
                .map_err(remote_error),
        }
    }

    fn close(&self, surface_id: &str) -> Result<(), CoreError> {
        match self {
            Self::Local(host) => host.close(surface_id),
            Self::Remote(client) => client.close_surface(surface_id).map_err(remote_error),
        }
    }

    fn focus(&self, surface_id: &str) -> Result<(), CoreError> {
        match self {
            Self::Local(host) => host.focus(surface_id),
            Self::Remote(_) => Ok(()),
        }
    }

    fn resize(&self, surface_id: &str, cols: u16, rows: u16) -> Result<(), CoreError> {
        match self {
            Self::Local(host) => host.resize(surface_id, cols, rows),
            Self::Remote(client) => client.resize(surface_id, cols, rows).map_err(remote_error),
        }
    }

    fn resize_pixels(
        &self,
        surface_id: &str,
        cols: u16,
        rows: u16,
        pixels: Option<(u32, u32)>,
    ) -> Result<(), CoreError> {
        match self {
            Self::Local(host) => host.resize_pixels(surface_id, cols, rows, pixels),
            Self::Remote(client) => client
                .resize_pixels(surface_id, cols, rows, pixels)
                .map_err(remote_error),
        }
    }

    fn pid_info(&self, surface_id: &str) -> Result<PidInfo, CoreError> {
        match self {
            Self::Local(host) => host.pid_info(surface_id),
            Self::Remote(client) => client.pid_info(surface_id).map_err(remote_error),
        }
    }

    fn notify_os(&self, notification: &Notification) -> Result<(), CoreError> {
        match self {
            Self::Local(host) => host.notify_os(notification),
            Self::Remote(_) => Ok(()),
        }
    }
}
