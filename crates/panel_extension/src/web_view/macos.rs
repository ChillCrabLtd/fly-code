use super::{
    CONTENT_SECURITY_POLICY, SCHEME, WebViewEvent, WebViewOptions, mime_type, resolve_file,
};
use anyhow::{Context as _, Result};
use block2::DynBlock;
use futures::channel::mpsc;
use gpui::{App, NativeView, Window};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, class, define_class, msg_send,
    rc::{Allocated, Retained},
    runtime::{AnyObject, NSObject},
    sel,
};
use objc2_foundation::{NSData, NSDictionary, NSString, NSURL};
use std::{path::PathBuf, ptr::NonNull};
use util::ResultExt as _;

#[link(name = "WebKit", kind = "framework")]
unsafe extern "C" {}

/// The name that `page_api.js` posts messages to.
const MESSAGE_HANDLER: &str = "flycode";

pub(crate) struct WebView {
    native_view: NativeView,
    web_view: Retained<AnyObject>,
    entry_url: Retained<NSURL>,
    /// The web view does not keep its navigation delegate alive.
    _delegate: Retained<PanelDelegate>,
}

impl WebView {
    pub(crate) fn new(options: WebViewOptions, window: &mut Window, cx: &mut App) -> Result<Self> {
        let main_thread =
            MainThreadMarker::new().context("web views can only be created on the main thread")?;
        let entry_url = NSURL::URLWithString(&NSString::from_str(&format!(
            "{SCHEME}://{}/{}",
            options.extension_id, options.entry
        )))
        .with_context(|| format!("invalid panel entry {:?}", options.entry))?;
        let delegate = PanelDelegate::new(
            DelegateState {
                root: options.root,
                host: options.extension_id,
                events: options.events,
            },
            main_thread,
        );

        let web_view = unsafe {
            let configuration: Retained<AnyObject> = msg_send![class!(WKWebViewConfiguration), new];
            let _: () = msg_send![
                &*configuration,
                setURLSchemeHandler: &*delegate,
                forURLScheme: &*NSString::from_str(SCHEME)
            ];

            let preferences: Retained<AnyObject> = msg_send![&*configuration, preferences];
            let _: () = msg_send![&*preferences, setFraudulentWebsiteWarningEnabled: false];

            let content_controller: Retained<AnyObject> =
                msg_send![&*configuration, userContentController];
            const AT_DOCUMENT_START: isize = 0;
            let script: Allocated<AnyObject> = msg_send![class!(WKUserScript), alloc];
            let script: Retained<AnyObject> = msg_send![
                script,
                initWithSource: &*NSString::from_str(&options.init_script),
                injectionTime: AT_DOCUMENT_START,
                forMainFrameOnly: true
            ];
            let _: () = msg_send![&*content_controller, addUserScript: &*script];
            let _: () = msg_send![
                &*content_controller,
                addScriptMessageHandler: &*delegate,
                name: &*NSString::from_str(MESSAGE_HANDLER)
            ];

            let web_view: Allocated<AnyObject> = msg_send![class!(WKWebView), alloc];
            let web_view: Retained<AnyObject> = msg_send![
                web_view,
                initWithFrame: objc2_foundation::NSRect::ZERO,
                configuration: &*configuration
            ];
            let _: () = msg_send![&*web_view, setNavigationDelegate: &*delegate];

            let draws_background: Retained<AnyObject> =
                msg_send![class!(NSNumber), numberWithBool: false];
            let _: () = msg_send![
                &*web_view,
                setValue: &*draws_background,
                forKey: &*NSString::from_str("drawsBackground")
            ];

            let can_be_inspected: bool =
                msg_send![&*web_view, respondsToSelector: sel!(setInspectable:)];
            if can_be_inspected {
                let _: () = msg_send![&*web_view, setInspectable: true];
            }
            web_view
        };

        let native_view = unsafe { NativeView::new(NonNull::from(&*web_view).cast(), window, cx) }?;
        let this = Self {
            native_view,
            web_view,
            entry_url,
            _delegate: delegate,
        };
        this.load();
        Ok(this)
    }

    pub(crate) fn native_view(&self) -> &NativeView {
        &self.native_view
    }

    /// Runs a script in the page.
    pub(crate) fn evaluate(&self, script: &str) {
        let no_completion_handler: Option<&DynBlock<dyn Fn(*mut AnyObject, *mut AnyObject)>> = None;
        unsafe {
            let _: () = msg_send![
                &*self.web_view,
                evaluateJavaScript: &*NSString::from_str(script),
                completionHandler: no_completion_handler
            ];
        }
    }

    /// Loads the page, again if it was loaded before.
    pub(crate) fn load(&self) {
        unsafe {
            let request: Retained<AnyObject> =
                msg_send![class!(NSURLRequest), requestWithURL: &*self.entry_url];
            let _: Option<Retained<AnyObject>> = msg_send![&*self.web_view, loadRequest: &*request];
        }
    }
}

impl Drop for WebView {
    fn drop(&mut self) {
        unsafe {
            let no_delegate: Option<&AnyObject> = None;
            let _: () = msg_send![&*self.web_view, setNavigationDelegate: no_delegate];
            let _: () = msg_send![&*self.web_view, stopLoading];
            let configuration: Retained<AnyObject> = msg_send![&*self.web_view, configuration];
            let content_controller: Retained<AnyObject> =
                msg_send![&*configuration, userContentController];
            let _: () = msg_send![
                &*content_controller,
                removeScriptMessageHandlerForName: &*NSString::from_str(MESSAGE_HANDLER)
            ];
        }
    }
}

struct DelegateState {
    root: PathBuf,
    host: String,
    events: mpsc::UnboundedSender<WebViewEvent>,
}

define_class!(
    /// Serves the panel's files, receives the page's messages, and keeps the page from
    /// navigating away.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "FlyCodePanelDelegate"]
    #[ivars = DelegateState]
    struct PanelDelegate;

    impl PanelDelegate {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive_script_message(&self, _controller: &AnyObject, message: &AnyObject) {
            let body = unsafe {
                let frame: Retained<AnyObject> = msg_send![message, frameInfo];
                let is_main_frame: bool = msg_send![&*frame, isMainFrame];
                if !is_main_frame {
                    return;
                }
                let body: Retained<AnyObject> = msg_send![message, body];
                body
            };
            if let Some(body) = body.downcast_ref::<NSString>() {
                self.send(WebViewEvent::Message(body.to_string()));
            }
        }

        #[unsafe(method(webView:startURLSchemeTask:))]
        fn start_task(&self, _web_view: &AnyObject, task: &AnyObject) {
            unsafe {
                let request: Retained<AnyObject> = msg_send![task, request];
                let Some(url): Option<Retained<NSURL>> = msg_send![&*request, URL] else {
                    return;
                };
                let (status, mime_type, data) = match self.read_file(&url) {
                    Some((mime_type, data)) => (200isize, mime_type, data),
                    None => (404, "text/plain", Vec::new()),
                };
                let headers = NSDictionary::from_retained_objects(
                    &[
                        &*NSString::from_str("Content-Type"),
                        &*NSString::from_str("Content-Security-Policy"),
                        &*NSString::from_str("Cache-Control"),
                    ],
                    &[
                        NSString::from_str(mime_type),
                        NSString::from_str(CONTENT_SECURITY_POLICY),
                        NSString::from_str("no-store"),
                    ],
                );
                let response: Allocated<AnyObject> = msg_send![class!(NSHTTPURLResponse), alloc];
                let response: Option<Retained<AnyObject>> = msg_send![
                    response,
                    initWithURL: &*url,
                    statusCode: status,
                    HTTPVersion: &*NSString::from_str("HTTP/1.1"),
                    headerFields: &*headers
                ];
                let Some(response) = response else {
                    return;
                };
                let _: () = msg_send![task, didReceiveResponse: &*response];
                let _: () = msg_send![task, didReceiveData: &*NSData::with_bytes(&data)];
                let _: () = msg_send![task, didFinish];
            }
        }

        #[unsafe(method(webView:stopURLSchemeTask:))]
        fn stop_task(&self, _web_view: &AnyObject, _task: &AnyObject) {}

        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide_policy(
            &self,
            _web_view: &AnyObject,
            action: &AnyObject,
            decision_handler: &DynBlock<dyn Fn(isize)>,
        ) {
            const CANCEL: isize = 0;
            const ALLOW: isize = 1;
            const LINK_ACTIVATED: isize = 0;
            let (url, navigation_type) = unsafe {
                let request: Retained<AnyObject> = msg_send![action, request];
                let url: Option<Retained<NSURL>> = msg_send![&*request, URL];
                let navigation_type: isize = msg_send![action, navigationType];
                (url, navigation_type)
            };
            let url = url
                .and_then(|url| url.absoluteString())
                .and_then(|url| url::Url::parse(&url.to_string()).log_err());
            let decision = match url {
                Some(url) if self.is_own_url(&url) => ALLOW,
                Some(url) => {
                    if navigation_type == LINK_ACTIVATED
                        && matches!(url.scheme(), "http" | "https" | "mailto")
                    {
                        self.send(WebViewEvent::OpenUrl(url.into()));
                    }
                    CANCEL
                }
                None => CANCEL,
            };
            decision_handler.call((decision,));
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn process_did_terminate(&self, _web_view: &AnyObject) {
            self.send(WebViewEvent::Crashed);
        }
    }
);

impl PanelDelegate {
    fn new(state: DelegateState, main_thread: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(main_thread).set_ivars(state);
        unsafe { msg_send![super(this), init] }
    }

    fn send(&self, event: WebViewEvent) {
        self.ivars().events.unbounded_send(event).ok();
    }

    fn is_own_url(&self, url: &url::Url) -> bool {
        url.scheme() == SCHEME && url.host_str() == Some(self.ivars().host.as_str())
    }

    fn read_file(&self, url: &NSURL) -> Option<(&'static str, Vec<u8>)> {
        let url = url::Url::parse(&url.absoluteString()?.to_string()).log_err()?;
        if !self.is_own_url(&url) {
            return None;
        }
        let decoded = urlencoding::decode(url.path()).log_err()?;
        let path = resolve_file(&self.ivars().root, &decoded)?;
        let data = std::fs::read(&path).log_err()?;
        Some((mime_type(&path), data))
    }
}
