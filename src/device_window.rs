//! Account and calendar UI. Only the bundled workspace has this IPC bridge.
use super::Nimbra;
use crate::mcp::calendar::{Identity, identity_from_storage};
use futures::{
    StreamExt as _,
    channel::{mpsc, oneshot},
};

#[path = "provider_return.rs"]
mod provider_return;
use gpui::{
    App, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Window,
    WindowOptions, div, px, size,
};
pub(super) use provider_return::Provider;
use provider_return::{Listener, Outcome, ProviderReturn, Resource, Target};
use serde::Deserialize;
use serde_json::{Value, json};
use wry::{
    NewWindowResponse, Rect, WebView,
    dpi::{LogicalPosition, LogicalSize},
};

const PAGE: &str = include_str!(concat!(env!("OUT_DIR"), "/index.html"));
const PROVIDER_PENDING_KEY: &str = "nimbra-auth-provider-pending";

pub(super) fn configured() -> bool {
    option_env!("NIMBRA_SUPABASE_URL").is_some_and(|url| !url.is_empty())
        && option_env!("NIMBRA_SUPABASE_PUBLISHABLE_KEY").is_some_and(|key| !key.is_empty())
}

pub(super) fn open_provider(owner: Entity<Nimbra>, provider: Provider, cx: &mut App) {
    show(owner, false, Some(provider), cx);
}

pub(super) fn open(owner: Entity<Nimbra>, cx: &mut App) {
    show(owner, false, None, cx)
}

// The bundled page owns refresh-token rotation. A silent pass uses the same
// singleton window and never opens a calendar, provider, or assistant session.
pub(super) fn start_background(cx: &mut Context<Nimbra>) {
    if option_env!("NIMBRA_SUPABASE_URL")
        .unwrap_or_default()
        .is_empty()
    {
        return;
    }
    let dir = nimbra_core::paths::data_dir()
        .map(std::path::Path::to_path_buf)
        .or_else(|| {
            #[cfg(target_os = "macos")]
            {
                std::env::var_os("HOME").map(|home| {
                    std::path::PathBuf::from(home).join("Library/Application Support/Nimbra")
                })
            }
            #[cfg(not(target_os = "macos"))]
            {
                None
            }
        });
    let Some(dir) = dir else { return };
    let record = dir
        .join(format!(
            "shared-{}",
            super::device_profile::workspace_store_name()
        ))
        .join("nimbra-auth.bin");
    cx.spawn(async move |owner, cx| {
        loop {
            let path = record.clone();
            let signed_in = cx
                .background_executor()
                .spawn(async move { path.is_file() })
                .await;
            if owner
                .update(cx, |_, cx| {
                    if signed_in {
                        let owner = cx.entity();
                        cx.defer(move |cx| show(owner, true, None, cx));
                    }
                })
                .is_err()
            {
                break;
            }
            cx.background_executor()
                .timer(std::time::Duration::from_secs(120))
                .await;
        }
    })
    .detach();
}

fn show(owner: Entity<Nimbra>, background: bool, intent: Option<Provider>, cx: &mut App) {
    for handle in cx.windows() {
        if let Some(window) = handle.downcast::<DeviceWindow>() {
            if !background {
                let _ = window.update(cx, |this, window, _| {
                    if let Some(intent) = intent {
                        this.provider_return = None;
                        this.provider_intent = Some(intent);
                    }
                    if this.background {
                        this.open_after_sync = true;
                    } else {
                        window.activate_window();
                        if intent.is_some() {
                            this.provider_event("nimbraProviderIntent");
                        }
                    }
                });
            }
            return;
        }
    }
    create(owner, background, intent, cx);
}

fn create(owner: Entity<Nimbra>, background: bool, intent: Option<Provider>, cx: &mut App) {
    let (display_id, bounds) = crate::popup::over_main_window(size(px(860.), px(700.)), cx);
    let options = WindowOptions {
        display_id,
        show: !background,
        focus: !background,
        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
        titlebar: Some(gpui::TitlebarOptions {
            title: Some("Account and calendars".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    if cx
        .open_window(options, |window, cx| {
            cx.new(|cx| DeviceWindow::new(owner.clone(), background, intent, window, cx))
        })
        .is_err()
        && !background
    {
        owner.update(cx, |n, cx| {
            n.notice = Some("The device workspace could not be opened.".into());
            cx.notify();
        });
    }
}

#[derive(Deserialize)]
struct Message {
    id: u32,
    #[serde(flatten)]
    request: Request,
}

#[derive(Deserialize)]
#[serde(tag = "method", rename_all = "camelCase")]
enum Request {
    StorageGet {
        key: String,
    },
    StorageSet {
        key: String,
        value: String,
    },
    StorageRemove {
        key: String,
    },
    OpenProvider {
        url: String,
    },
    BeginProviderReturn {
        resource: String,
        provider: String,
    },
    TakeProviderReturn,
    TakeProviderIntent,
    ListAccounts,
    MailSession {
        #[serde(rename = "userId")]
        user_id: Option<String>,
        #[serde(rename = "accessToken")]
        access_token: Option<String>,
    },
    BackgroundDone,
    AssistantCalendar {
        request: super::mcp_native::CalendarWorkspaceRequest,
    },
    Sync {
        action: String,
        enrollments: Vec<super::device_profile::Enrollment>,
        #[serde(rename = "userId")]
        user_id: String,
        #[serde(rename = "accessToken")]
        access_token: String,
    },
}

fn provider_url(value: &str) -> Option<(Provider, url::Url)> {
    let url = url::Url::parse(value).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let provider = match url.host_str()? {
        "accounts.google.com" => Provider::Google,
        "login.microsoftonline.com" => Provider::Microsoft,
        _ => return None,
    };
    Some((provider, url))
}

fn stored(request: Request) -> anyhow::Result<Value> {
    let (key, write) = match request {
        Request::StorageGet { key } => (key, None),
        Request::StorageSet { key, value } => (key, Some(Some(value))),
        Request::StorageRemove { key } => (key, Some(None)),
        _ => anyhow::bail!("Unknown workspace operation."),
    };
    anyhow::ensure!(
        matches!(
            key.as_str(),
            "nimbra-auth" | "nimbra-auth-user" | "nimbra-auth-code-verifier" | PROVIDER_PENDING_KEY
        ),
        "Unknown session key."
    );
    let store = crate::store::Store::open_shared(&super::device_profile::workspace_store_name())?;
    match write {
        None => Ok(json!(store.load::<String>(&key))),
        Some(Some(value)) => {
            if key == "nimbra-auth" {
                let previous = store
                    .load::<String>(&key)
                    .as_deref()
                    .and_then(identity_from_storage);
                let next = identity_from_storage(&value);
                if next.is_none() || previous != next {
                    store.remove(PROVIDER_PENDING_KEY);
                }
            }
            store.save(&key, &value)?;
            Ok(Value::Null)
        }
        Some(None) => {
            store.remove(&key);
            if key == "nimbra-auth" {
                store.remove(PROVIDER_PENDING_KEY);
            }
            Ok(Value::Null)
        }
    }
}

struct DeviceWindow {
    background: bool,
    open_after_sync: bool,
    view: crate::native_child::Child<WebView>,
    provider_intent: Option<Provider>,
    provider_session: Option<Identity>,
    return_number: u64,
    provider_return: Option<ActiveReturn>,
}

struct ActiveReturn {
    listener: Listener,
    target: Target,
    outcome: Option<ProviderReturn>,
}

impl DeviceWindow {
    fn new(
        owner: Entity<Nimbra>,
        background: bool,
        provider_intent: Option<Provider>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (send, mut receive) = mpsc::channel::<Message>(64);
        let window_handle = window.window_handle();
        #[cfg(windows)]
        let (attached, start_page) = oneshot::channel();
        let view = crate::native_child::build(
            window,
            cx,
            move |parent| {
                #[cfg(target_os = "macos")]
                let builder = wry::WebViewBuilder::new()
                    .with_html(PAGE)
                    .with_navigation_handler(|url| url == "about:blank");
                #[cfg(windows)]
                let mut context = crate::windows_platform::webview_context()?;
                #[cfg(windows)]
                let builder = crate::windows_platform::WORKSPACE.install(
                    crate::windows_platform::webview_builder(&mut context),
                    PAGE.as_bytes().into(),
                );
                let builder = if background {
                    builder.with_initialization_script("window.nimbraBackground = true;")
                } else {
                    builder
                };
                builder
                    .with_incognito(true)
                    .with_devtools(false)
                    .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
                    .with_ipc_handler(move |request| {
                        #[cfg(windows)]
                        if request.uri() != crate::windows_platform::WORKSPACE.url {
                            return;
                        }
                        let body = request.body();
                        if body.len() <= 65536
                            && let Ok(message) = serde_json::from_str(body)
                        {
                            let _ = send.clone().try_send(message);
                        }
                    })
                    .build_as_child(parent)
                    .ok()
            },
            #[cfg(windows)]
            move |view, hwnd| {
                crate::native_child::attach(view, hwnd)?;
                attached.send(()).ok()
            },
        );
        if background {
            let owner = owner.clone();
            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(95))
                    .await;
                let _ = this.update_in(cx, |this: &mut DeviceWindow, window, cx| {
                    this.finish_background(owner, window, cx)
                });
            })
            .detach();
        }
        cx.spawn(async move |this, cx| {
            // Start the trusted page on the next foreground turn, through its installed
            // handle. This also starts a hidden workspace without waiting for a render.
            #[cfg(windows)]
            {
                if start_page.await.is_err() {
                    return;
                }
                let started = this.update(cx, |this: &mut DeviceWindow, cx| {
                    if this.view.get().is_some_and(|view| {
                        view.load_url(crate::windows_platform::WORKSPACE.url)
                            .is_ok()
                    }) {
                        return true;
                    }
                    this.view = crate::native_child::Child::ready(None);
                    cx.notify();
                    false
                });
                if !started.unwrap_or(false) {
                    return;
                }
            }
            while let Some(Message { id, request }) = receive.next().await {
                if this.upgrade().is_none() {
                    break;
                }
                if matches!(request, Request::BackgroundDone) && background {
                    let _ = window_handle.update(cx, |root, window, cx| {
                        if let Ok(view) = root.downcast::<DeviceWindow>() {
                            view.update(cx, |this, cx| {
                                this.finish_background(owner.clone(), window, cx)
                            });
                        }
                    });
                    break;
                }
                let result = match request {
                    Request::MailSession {
                        user_id,
                        access_token,
                    } => {
                        let identity = user_id.as_ref().zip(access_token.as_ref()).and_then(
                            |(user, token)| {
                                identity_from_storage(
                                    &json!({"user": {"id": user}, "access_token": token})
                                        .to_string(),
                                )
                            },
                        );
                        let replaced = this
                            .update(cx, |this, _| this.provider_session_changed(identity))
                            .unwrap_or(false);
                        if replaced {
                            let _ = cx
                                .background_executor()
                                .spawn(async {
                                    stored(Request::StorageRemove {
                                        key: PROVIDER_PENDING_KEY.into(),
                                    })
                                })
                                .await;
                        }
                        super::accounts::sync_broker(&owner, cx, user_id, access_token)
                            .await
                            .map(|count| json!({ "count": count }))
                    }
                    Request::BeginProviderReturn { resource, provider } => this
                        .update(cx, |this, cx| {
                            let (Some(resource), Some(provider)) =
                                (Resource::parse(&resource), Provider::parse(&provider))
                            else {
                                return Err("Unrecognized OAuth return target.".to_owned());
                            };
                            this.begin_provider_return(
                                Target { resource, provider },
                                window_handle,
                                cx,
                            )
                        })
                        .map_err(|_| "The workspace is closed.".to_owned())
                        .and_then(|result| result),
                    Request::TakeProviderReturn => this
                        .update(cx, |this, _| this.take_provider_return())
                        .map_err(|_| "The workspace is closed.".to_owned()),
                    Request::TakeProviderIntent => this
                        .update(cx, |this, _| {
                            if this.background {
                                Value::Null
                            } else {
                                json!(this.provider_intent.take().map(Provider::as_str))
                            }
                        })
                        .map_err(|_| "The workspace is closed.".to_owned()),
                    Request::OpenProvider { url } => this
                        .update(cx, |this, cx| {
                            let (provider, url) =
                                provider_url(&url).ok_or("Unrecognized sign-in provider.")?;
                            if let Some(pending) = &this.provider_return {
                                let mut states =
                                    url.query_pairs().filter(|(key, _)| key == "state");
                                if pending.target.provider != provider
                                    || !states.next().is_some_and(|(_, state)| {
                                        states.next().is_none() && pending.listener.arm(&state)
                                    })
                                {
                                    return Err("Invalid provider authorization state.".to_owned());
                                }
                            }
                            cx.open_url(url.as_str());
                            Ok(Value::Null)
                        })
                        .map_err(|_| "The workspace is closed.".to_owned())
                        .and_then(|result| result),
                    Request::AssistantCalendar { request } if !background => {
                        super::mcp_native::calendar_workspace(&owner, window_handle, cx, request)
                            .await
                    }
                    Request::AssistantCalendar { .. } => {
                        Err("Open Account and calendars to manage assistant access.".to_owned())
                    }
                    Request::ListAccounts => owner
                        .read_with(cx, |n, _| {
                            Value::Array(
                                n.settings
                                    .accounts
                                    .iter()
                                    .filter(|a| a.servers.is_some() && a.oauth.is_none())
                                    .map(|a| json!({"id": a.id, "email": a.email}))
                                    .collect(),
                            )
                        })
                        .map_err(|_| "The mail window is closed.".to_owned()),
                    Request::Sync { ref action, .. } if background && action != "sync" => {
                        Err("Open the workspace to make this change.".to_owned())
                    }
                    Request::Sync {
                        action,
                        enrollments,
                        user_id,
                        access_token,
                    } => {
                        super::device_profile::sync(
                            &owner,
                            cx,
                            &action,
                            enrollments,
                            user_id,
                            access_token,
                        )
                        .await
                    }
                    storage => {
                        let read_session =
                            matches!(&storage, Request::StorageGet { key } if key == "nimbra-auth");
                        match &storage {
                            Request::StorageSet { key, value } if key == "nimbra-auth" => {
                                let identity = identity_from_storage(value);
                                let _ = owner.update(cx, |this, _| {
                                    this.calendar_session_changed(identity.as_ref());
                                });
                                let _ = this
                                    .update(cx, |this, _| this.provider_session_changed(identity));
                            }
                            Request::StorageRemove { key } if key == "nimbra-auth" => {
                                let _ =
                                    this.update(cx, |this, _| this.provider_session_changed(None));
                                let _ =
                                    owner.update(cx, |this, _| this.calendar_session_changed(None));
                            }
                            _ => {}
                        }
                        let result = cx
                            .background_executor()
                            .spawn(async move { stored(storage) })
                            .await
                            .map_err(|_| {
                                "The device's secure session store is unavailable.".to_owned()
                            });
                        if read_session {
                            let identity = result
                                .as_ref()
                                .ok()
                                .and_then(Value::as_str)
                                .and_then(identity_from_storage);
                            let _ =
                                this.update(cx, |this, _| this.provider_session_changed(identity));
                        }
                        result
                    }
                };
                if this
                    .update(cx, |this, _| {
                        if let Some(view) = this.view.get() {
                            let ok = result.is_ok();
                            let value = result.unwrap_or_else(Value::String);
                            let _ = view
                                .evaluate_script(&format!("window.nimbraReply({id},{ok},{value})"));
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            view,
            background,
            open_after_sync: false,
            provider_intent,
            provider_session: None,
            return_number: 0,
            provider_return: None,
        }
    }

    fn provider_session_changed(&mut self, next: Option<Identity>) -> bool {
        if self.provider_session == next {
            return false;
        }
        let replaced = self.provider_session.is_some();
        self.provider_return = None;
        if replaced {
            self.provider_intent = None;
        }
        self.provider_session = next;
        replaced
    }

    fn begin_provider_return(
        &mut self,
        target: Target,
        window: gpui::AnyWindowHandle,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        if self.background || self.view.get().is_none() || self.provider_session.is_none() {
            return Err("Open the workspace and sign in before connecting a provider.".to_owned());
        }
        self.provider_return = None;
        let (send, receive) = oneshot::channel();
        let listener = Listener::start(target, move |outcome| {
            let _ = send.send(outcome);
        })
        .map_err(|_| "Could not open the provider return listener.".to_owned())?;
        let port = listener.port();
        self.return_number = self.return_number.wrapping_add(1);
        let number = self.return_number;
        self.provider_return = Some(ActiveReturn {
            listener,
            target,
            outcome: None,
        });

        cx.spawn(async move |this, cx| {
            let outcome = receive.await.ok();
            let ready = this
                .update(cx, |this, _| {
                    if this.return_number != number {
                        return false;
                    }
                    let Some(pending) = this.provider_return.as_mut() else {
                        return false;
                    };
                    if outcome.is_none() || pending.listener.expired() {
                        this.provider_return = None;
                        return false;
                    }
                    pending.outcome = outcome;
                    true
                })
                .unwrap_or(false);
            if ready {
                let _ = window.update(cx, |_, window, cx| {
                    cx.activate(true);
                    window.activate_window();
                });
                let _ = this.update(cx, |this, _| this.provider_event("nimbraProviderReturn"));
            }
        })
        .detach();
        Ok(json!({ "kind": "loopback", "port": port }))
    }

    fn take_provider_return(&mut self) -> Value {
        let Some(pending) = self.provider_return.as_mut() else {
            return Value::Null;
        };
        if pending.listener.expired() {
            self.provider_return = None;
            return Value::Null;
        }
        let Some(outcome) = pending.outcome.take() else {
            return Value::Null;
        };
        let resource = pending.target.resource.as_str();
        let provider = pending.target.provider.as_str();
        self.provider_return = None;
        let mut result = match outcome.outcome {
            Outcome::Receipt(receipt) => {
                json!({ "resource": resource, "provider": provider, "receipt": receipt })
            }
            Outcome::Cancelled => {
                json!({ "resource": resource, "provider": provider, "cancelled": true })
            }
        };
        if let Some(attempt) = outcome.attempt {
            result["attempt"] = Value::String(attempt);
        }
        result
    }

    fn provider_event(&self, event: &'static str) {
        if let Some(view) = self.view.get() {
            let _ = view.evaluate_script(&format!("window.dispatchEvent(new Event('{event}'))"));
        }
    }

    fn finish_background(
        &mut self,
        owner: Entity<Nimbra>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.remove_window();
        if std::mem::take(&mut self.open_after_sync) {
            let intent = self.provider_intent.take();
            cx.defer(move |cx| create(owner, false, intent, cx));
        }
    }
}

impl Render for DeviceWindow {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        if let Some(view) = self.view.get() {
            let bounds = window.viewport_size();
            let _ = view.set_bounds(Rect {
                position: LogicalPosition::new(0., 0.).into(),
                size: LogicalSize::new(
                    f64::from(f32::from(bounds.width)),
                    f64::from(f32::from(bounds.height)),
                )
                .into(),
            });
            div()
        } else if self.view.pending() {
            div()
        } else {
            div().child("The device workspace requires a system web view.")
        }
    }
}
