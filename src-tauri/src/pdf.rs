//! A window's page as a PDF file (the exported report). On Windows, WebView2
//! prints it straight to the file. On macOS the system's print window opens
//! on it, and its PDF menu saves it.

/// A4, in inches, with half-inch margins (the page lays itself out for them).
#[cfg(target_os = "windows")]
const PAGE: (f64, f64) = (8.27, 11.69);
#[cfg(target_os = "windows")]
const MARGIN: f64 = 0.5;

/// Whether this system saves the PDF itself (else: the print window).
pub const DIRECT: bool = cfg!(target_os = "windows");

#[cfg(target_os = "windows")]
pub async fn save(window: &tauri::WebviewWindow, path: &std::path::Path) -> Result<(), String> {
    use std::sync::{Arc, Mutex};
    use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2Environment6, ICoreWebView2_7};
    use webview2_com::PrintToPdfCompletedHandler;
    use windows_core::{Interface, HSTRING};

    type Done = Arc<Mutex<Option<tokio::sync::oneshot::Sender<Result<(), String>>>>>;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let done: Done = Arc::new(Mutex::new(Some(tx)));
    let send = |done: &Done, r: Result<(), String>| {
        if let Some(tx) = done.lock().unwrap().take() {
            let _ = tx.send(r);
        }
    };
    let file = HSTRING::from(path);
    let d = done.clone();
    window
        .with_webview(move |wv| {
            let handler_done = d.clone();
            let run = || -> windows_core::Result<()> {
                unsafe {
                    let core: ICoreWebView2_7 = wv.controller().CoreWebView2()?.cast()?;
                    let env: ICoreWebView2Environment6 = wv.environment().cast()?;
                    let s = env.CreatePrintSettings()?;
                    s.SetPageWidth(PAGE.0)?;
                    s.SetPageHeight(PAGE.1)?;
                    s.SetMarginTop(MARGIN)?;
                    s.SetMarginBottom(MARGIN)?;
                    s.SetMarginLeft(MARGIN)?;
                    s.SetMarginRight(MARGIN)?;
                    s.SetShouldPrintBackgrounds(true)?;
                    s.SetShouldPrintHeaderAndFooter(false)?;
                    let handler = PrintToPdfCompletedHandler::create(Box::new(move |result, ok| {
                        let r = match (result, ok) {
                            (Ok(()), true) => Ok(()),
                            _ => Err("The PDF couldn't be written there".to_string()),
                        };
                        send(&handler_done, r);
                        Ok(())
                    }));
                    core.PrintToPdf(&file, &s, &handler)
                }
            };
            if let Err(e) = run() {
                send(&d, Err(format!("The PDF couldn't be made ({})", e.message())));
            }
        })
        .map_err(|e| e.to_string())?;
    match tokio::time::timeout(std::time::Duration::from_secs(60), rx).await {
        Ok(Ok(r)) => r,
        _ => Err("The PDF took too long to make".into()),
    }
}

/// macOS (and elsewhere): the system's print window, on the shown page.
#[cfg(not(target_os = "windows"))]
pub async fn save(window: &tauri::WebviewWindow, _path: &std::path::Path) -> Result<(), String> {
    window.show().map_err(|e| e.to_string())?;
    window.print().map_err(|e| e.to_string())
}
