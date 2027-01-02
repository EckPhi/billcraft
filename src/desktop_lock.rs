//! Asks for Touch ID, Windows Hello or the password of the computer before the desktop app opens.
//!
//! This keeps other people away from an open computer. It does not encrypt the sign-in, which
//! programs of the same computer account can read.
use serde::Serialize;

/// What this computer asks for.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub enum Lock {
    /// Also accepts the password of the Mac.
    TouchId,
    MacPassword,
    WindowsHello,
}

#[derive(Debug)]
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub enum Answer {
    Yes,
    Cancelled,
    Failed(String),
}

#[cfg(target_os = "macos")]
mod system {
    use super::{Answer, Lock};
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_foundation::{NSError, NSString};
    use objc2_local_authentication::{LABiometryType, LAContext, LAError, LAPolicy};
    use tao::window::Window;

    const POLICY: LAPolicy = LAPolicy::DeviceOwnerAuthentication;

    pub fn available() -> anyhow::Result<Option<Lock>> {
        // SAFETY: These methods have no requirements beyond their types.
        unsafe {
            let context = LAContext::new();
            // Without a password, macOS cannot ask for anything. Other errors pass again.
            if let Err(error) = context.canEvaluatePolicy_error(POLICY) {
                if error.code() == LAError::PasscodeNotSet.0 {
                    return Ok(None);
                }
            }
            let biometrics = LAPolicy::DeviceOwnerAuthenticationWithBiometrics;
            let works = context.canEvaluatePolicy_error(biometrics).is_ok();
            Ok(Some(
                match works && context.biometryType() == LABiometryType::TouchID {
                    true => Lock::TouchId,
                    false => Lock::MacPassword,
                },
            ))
        }
    }

    pub fn ask(_: &Window, reason: &str, done: impl Fn(Answer) + Send + 'static) {
        // SAFETY: These methods have no requirements beyond their types. The system calls the
        // block on a thread of its own, so `done` is `Send`. The block keeps the context alive.
        unsafe {
            let context = LAContext::new();
            let alive = context.clone();
            let reply = RcBlock::new(move |success: Bool, error: *mut NSError| {
                let _ = &alive;
                let cancelled = [
                    LAError::UserCancel,
                    LAError::SystemCancel,
                    LAError::AppCancel,
                ];
                done(match error.as_ref() {
                    _ if success.as_bool() => Answer::Yes,
                    Some(error) if cancelled.iter().any(|known| known.0 == error.code()) => {
                        Answer::Cancelled
                    }
                    Some(error) => Answer::Failed(error.localizedDescription().to_string()),
                    None => Answer::Cancelled,
                });
            });
            context.evaluatePolicy_localizedReason_reply(
                POLICY,
                &NSString::from_str(reason),
                &reply,
            );
        }
    }
}

#[cfg(windows)]
mod system {
    use super::{Answer, Lock};
    use tao::platform::windows::WindowExtWindows;
    use tao::window::Window;
    use windows::core::{factory, Result, HSTRING};
    use windows::Security::Credentials::UI::{
        UserConsentVerificationResult as Verified, UserConsentVerifier,
        UserConsentVerifierAvailability as Availability,
    };
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::WinRT::IUserConsentVerifierInterop;
    use windows_future::IAsyncOperation;

    pub fn available() -> anyhow::Result<Option<Lock>> {
        // The window thread must not wait for Windows, so another one does.
        let found = std::thread::spawn(|| UserConsentVerifier::CheckAvailabilityAsync()?.join());
        let found = found
            .join()
            .map_err(|_| anyhow::anyhow!("Windows Hello does not answer"))??;
        Ok(match found {
            // Nobody could ever answer, for example after an administrator turned it off.
            Availability::DeviceNotPresent
            | Availability::NotConfiguredForUser
            | Availability::DisabledByPolicy => None,
            // A busy sensor works again later.
            _ => Some(Lock::WindowsHello),
        })
    }

    pub fn ask(window: &Window, reason: &str, done: impl Fn(Answer) + Send + 'static) {
        let asked = || -> Result<IAsyncOperation<Verified>> {
            let verifier = factory::<UserConsentVerifier, IUserConsentVerifierInterop>()?;
            // SAFETY: The window exists during the call.
            unsafe {
                verifier.RequestVerificationForWindowAsync(
                    HWND(window.hwnd() as *mut _),
                    &HSTRING::from(reason),
                )
            }
        };
        let asked = asked();
        std::thread::spawn(move || {
            done(match asked.and_then(|asked| asked.join()) {
                Ok(Verified::Verified) => Answer::Yes,
                Ok(Verified::Canceled) => Answer::Cancelled,
                Ok(Verified::RetriesExhausted) => Answer::Failed("Too many attempts".into()),
                Ok(_) => Answer::Failed("Windows Hello is not ready. Try again".into()),
                Err(error) => Answer::Failed(error.message()),
            });
        });
    }
}

#[cfg(target_os = "linux")]
mod system {
    use super::{Answer, Lock};
    use tao::window::Window;

    /// Linux has no question that works on every desktop.
    pub fn available() -> anyhow::Result<Option<Lock>> {
        Ok(None)
    }

    pub fn ask(_: &Window, _: &str, done: impl Fn(Answer) + Send + 'static) {
        done(Answer::Failed(
            "Windows Hello is not ready. Try again".into(),
        ));
    }
}

/// `available` is Ok(None) if nothing is set up that this computer could ask for.
pub use system::{ask, available};
