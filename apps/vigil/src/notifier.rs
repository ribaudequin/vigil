//! System notification backend built on `notify-rust`.

use vigil_service::Notifier;

/// Desktop notifier. Linux needs a D-Bus notification service, Windows the
/// installed Start menu shortcut with the AppUserModelID, and macOS
/// Notification Center. Failures are returned to the service for one retry.
pub struct SystemNotifier;

impl Notifier for SystemNotifier {
    fn notify(&self, summary: &str) -> Result<(), String> {
        notify_rust::Notification::new()
            .appname("Vigil")
            .summary("Vigil")
            .body(summary)
            .show()
            .map(|_| ())
            .map_err(|err| err.to_string())
    }
}
