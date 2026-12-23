//! The sentences the server's answers and refusals are put into, in the reader's
//! language (`ModlightSignIn` results, the shortener's and the uploader's refusals,
//! `MainWindow.ReportFailure`).

use std::io::{self, ErrorKind};

use modlight_api::{ApiError, SignInFailure};

use crate::l10n::{Arg, Key, format, port, s, t, uploaders};

/// What a failed sign-in tells the person.
pub fn sign_in_failure(failure: &SignInFailure) -> String {
    match failure {
        SignInFailure::InvalidHost => t(s::ModlightSignIn_InvalidHost).to_string(),
        SignInFailure::ListenerFailed(message) => format(
            t(s::ModlightSignIn_ListenerFailed),
            &[Arg::from(message.as_str())],
        ),
        SignInFailure::TimedOut => t(s::ModlightSignIn_TimedOut).to_string(),
        SignInFailure::Canceled => t(s::ModlightSignIn_Canceled).to_string(),
        SignInFailure::Denied(None) => t(s::ModlightSignIn_Denied).to_string(),
        SignInFailure::Denied(Some(reason)) => format(
            t(s::ModlightSignIn_DeniedWithReason),
            &[Arg::from(reason.as_str())],
        ),
        SignInFailure::NoToken => t(s::ModlightSignIn_NoToken).to_string(),
        SignInFailure::Unreachable { origin, error } => unreachable(origin, error),
        SignInFailure::TokenRejected => t(s::ModlightSignIn_TokenRejected).to_string(),
    }
}

/// "Signed in as Alex Rivera."
pub fn signed_in_as(name: &str) -> String {
    format(t(s::ModlightSignIn_SignedInAs), &[Arg::from(name)])
}

/// "Could not reach http://...: `<reason>`".
pub fn unreachable(host: &str, error: &ApiError) -> String {
    format(
        t(s::ModlightSignIn_Unreachable),
        &[Arg::from(host), Arg::from(reason(error))],
    )
}

/// Why a call failed, as a sentence for the person. Not upstream, which quotes .NET's
/// English in every language.
pub fn reason(error: &ApiError) -> String {
    match error {
        ApiError::Transport(text) => plain(text),
        ApiError::Timeout => t(port::ProblemNoAnswerInTime).to_string(),
        ApiError::Decode(_) => t(port::ProblemUnreadableAnswer).to_string(),
        ApiError::NotSupported => t(port::ProblemServerTooOld).to_string(),
        ApiError::Status(status) => server_status(*status),
        ApiError::Refused {
            status,
            detail,
            reason: None,
        } if detail.is_empty() => server_status(*status),
        ApiError::Unauthorized => t(uploaders::Modlight_Token_not_recognized).to_string(),
        ApiError::AdminForbidden => t(uploaders::Modlight_Token_not_allowed).to_string(),
        ApiError::Locked(_) => t(port::VaultFilesLocked).to_string(),
        ApiError::Refused { .. } | ApiError::Cancelled => error.to_string(),
    }
}

/// [`reason`] for a request that is not one to the Modlight server.
pub fn web(error: reqwest::Error) -> String {
    reason(&ApiError::from_reqwest(error))
}

/// Why a picture could not be opened.
pub fn picture(error: &image::ImageError) -> String {
    use image::ImageError;
    match error {
        ImageError::IoError(error) => io(error),
        ImageError::Unsupported(_) => t(port::ProblemNotAPicture).to_string(),
        ImageError::Decoding(_) => t(port::ProblemPictureDamaged).to_string(),
        ImageError::Limits(_) => t(port::ProblemPictureTooLarge).to_string(),
        other => other.to_string(),
    }
}

fn server_status(status: u16) -> String {
    let status = match modlight_api::reason_phrase(status) {
        Some(phrase) => format!("{status} ({phrase})"),
        None => status.to_string(),
    };
    format(t(port::ProblemServerStatus), &[Arg::from(status)])
}

/// What went wrong with a file or a connection, as a sentence for the person.
pub fn io(error: &io::Error) -> String {
    match system_error(error) {
        Some(key) => t(key).to_string(),
        None => error.to_string(),
    }
}

/// `text` with what the system said of a failure ("Connection refused (os error 61)") put
/// as a sentence for the person, in their language. Anything else stays as it is.
pub fn plain(text: &str) -> String {
    let lines: Vec<String> = text.split('\n').map(plain_line).collect();
    lines.join("\n")
}

fn plain_line(line: &str) -> String {
    let code = line.split_once("(os error ").and_then(|(_, rest)| {
        let (code, _) = rest.split_once(')')?;
        code.parse().ok()
    });
    if let Some(error) = code.map(io::Error::from_raw_os_error)
        && let Some(key) = system_error(&error)
    {
        return line.replacen(&error.to_string(), t(key), 1);
    }
    // The network libraries' own words, which always stand alone.
    let has = |words: &[&str]| words.iter().any(|w| line.contains(w));
    if has(&["failed to lookup address"]) {
        t(port::ProblemServerNotFound).to_string()
    } else if has(&["operation timed out", "deadline has elapsed"]) {
        t(port::ProblemNoAnswerInTime).to_string()
    } else if has(&[
        "connection closed before message completed",
        "end of file before message length reached",
        "error reading a body from connection",
        "unexpected EOF during chunk",
        "without sending TLS close_notify",
    ]) {
        t(port::ProblemConnectionBroke).to_string()
    } else if let Some((_, why)) = line.split_once("invalid peer certificate: ") {
        format(t(port::ProblemCertificate), &[Arg::from(why)])
    } else if has(&["corrupt message of type InvalidContentType"]) {
        t(port::ProblemNotHttps).to_string()
    } else {
        line.to_string()
    }
}

/// The sentence for an error of the system, when there is one that says more than it.
fn system_error(error: &io::Error) -> Option<Key> {
    Some(match error.kind() {
        ErrorKind::ConnectionRefused => port::ProblemServerRefused,
        ErrorKind::ConnectionReset
        | ErrorKind::ConnectionAborted
        | ErrorKind::NotConnected
        | ErrorKind::BrokenPipe => port::ProblemConnectionBroke,
        ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable | ErrorKind::NetworkDown => {
            port::ProblemNoNetwork
        }
        ErrorKind::TimedOut => port::ProblemNoAnswerInTime,
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => port::ProblemDiskFull,
        ErrorKind::PermissionDenied => port::ProblemNoAccess,
        ErrorKind::NotFound => port::ProblemNotFound,
        ErrorKind::ReadOnlyFilesystem => port::ProblemReadOnly,
        ErrorKind::InvalidFilename => port::ProblemName,
        ErrorKind::ResourceBusy => port::ProblemInUse,
        ErrorKind::AlreadyExists => port::ProblemAlreadyExists,
        _ => match error.raw_os_error()? {
            // `WSAHOST_NOT_FOUND` and the three after it.
            11001..=11004 if cfg!(windows) => port::ProblemServerNotFound,
            // `ERROR_SHARING_VIOLATION`.
            32 if cfg!(windows) => port::ProblemInUse,
            // `EIO`.
            5 if cfg!(unix) => port::ProblemDiskFailed,
            _ => return None,
        },
    })
}

/// A short-link refusal: the server's `reason` token first, the status as a fallback.
pub fn short_link_refusal(error: &ApiError) -> String {
    let (status, detail, reason) = match error {
        ApiError::Refused {
            status,
            detail,
            reason,
        } => (*status, detail.as_str(), reason.as_deref()),
        ApiError::Unauthorized => (401, "", None),
        other => return self::reason(other),
    };
    let by_reason = match reason {
        Some("invalid-url") => Some(uploaders::Modlight_Link_invalid_url),
        Some("invalid-code") => Some(uploaders::Modlight_Link_invalid_code),
        Some("code-taken") => Some(uploaders::Modlight_Address_taken),
        Some("code-too-long") => Some(uploaders::Modlight_Link_code_too_long),
        Some("root-not-allowed") => Some(uploaders::Modlight_Link_root_not_allowed),
        Some("no-tag") => Some(uploaders::Modlight_Link_no_tag),
        Some("rate-limited") => Some(uploaders::Modlight_Too_many_requests),
        _ => None,
    };
    let message = match by_reason {
        Some(key) => t(key).to_string(),
        None => match status {
            401 => t(uploaders::Modlight_Token_not_recognized).to_string(),
            403 => t(uploaders::Modlight_Token_not_allowed).to_string(),
            409 => t(uploaders::Modlight_Address_taken).to_string(),
            429 => t(uploaders::Modlight_Too_many_requests).to_string(),
            other => format(
                t(uploaders::Modlight_Server_refused),
                &[Arg::Int(other as i64)],
            ),
        },
    };
    with_detail(message, detail)
}

/// An upload refusal by status (`Modlight.ReportRefusal`).
pub fn upload_refusal(status: u16, server_text: Option<&str>) -> String {
    let message = match status {
        400 => t(uploaders::Modlight_Request_rejected).to_string(),
        401 => t(uploaders::Modlight_Account_disabled).to_string(),
        404 => t(uploaders::Modlight_Token_not_recognized).to_string(),
        409 => t(uploaders::Modlight_Address_taken).to_string(),
        413 => t(uploaders::Modlight_File_too_large).to_string(),
        507 => t(uploaders::Modlight_Out_of_space).to_string(),
        other => format(
            t(uploaders::Modlight_Server_refused),
            &[Arg::Int(other as i64)],
        ),
    };
    with_detail(message, server_text.unwrap_or(""))
}

fn with_detail(message: String, detail: &str) -> String {
    if detail.is_empty() {
        message
    } else {
        format!("{message}\n{detail}")
    }
}

/// How a failed library action is reported in a notice (`MainWindow.ReportFailure`):
/// (title, detail, is the remedy signing in again).
pub fn library_failure(error: &ApiError, host: &str) -> (String, String, bool) {
    match error {
        ApiError::Unauthorized => (t(s::MySpace_TokenRejected).to_string(), String::new(), true),
        // Not upstream: the account's files are encrypted and locked. The token is fine:
        // the remedy is the file password above the files, never signing in again.
        ApiError::Locked(_) => (
            t(port::VaultFilesLocked).to_string(),
            t(port::VaultFilesLockedDetail).to_string(),
            false,
        ),
        ApiError::Refused { detail, reason, .. } => (
            t(s::MySpace_ServerRefused).to_string(),
            if detail.is_empty() {
                crate::library::convert::refusal_text(reason.as_deref().unwrap_or("")).to_string()
            } else {
                detail.clone()
            },
            false,
        ),
        other => (unreachable(host, other), String::new(), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::l10n::{Language, set_thread_language};

    /// "Nie udało się połączyć z https://...: failed to lookup address information: nodename
    /// nor servname provided, or not known" told nobody what to do.
    #[test]
    fn the_systems_words_become_a_sentence() {
        set_thread_language(Some(Language::Polish));
        let system = |kind: ErrorKind| {
            (1..12_000)
                .map(io::Error::from_raw_os_error)
                .find(|error| error.kind() == kind)
                .map(|error| plain(&format!("/a/b.png: {error}")))
                .unwrap()
        };
        for (kind, sentence) in [
            (
                ErrorKind::ConnectionRefused,
                "Serwer nie przyjmuje połączeń. Możliwe, że jest wyłączony.",
            ),
            (ErrorKind::BrokenPipe, "Połączenie zostało przerwane."),
            (ErrorKind::ConnectionReset, "Połączenie zostało przerwane."),
            (ErrorKind::NetworkUnreachable, "Nie ma połączenia z siecią."),
            (ErrorKind::TimedOut, "Serwer nie odpowiedział na czas."),
            (ErrorKind::StorageFull, "Na dysku nie ma już miejsca."),
            (ErrorKind::PermissionDenied, "System nie pozwala na dostęp."),
            (ErrorKind::NotFound, "Plik lub folder nie istnieje."),
        ] {
            assert_eq!(system(kind), format!("/a/b.png: {sentence}"));
        }
        for (said, sentence) in [
            (
                "failed to lookup address information: nodename nor servname provided, or not known",
                "Nie znaleziono adresu serwera. Sprawdź połączenie z internetem i sam adres.",
            ),
            (
                "connection closed before message completed",
                "Połączenie zostało przerwane.",
            ),
            (
                "invalid peer certificate: UnknownIssuer",
                "Certyfikat bezpieczeństwa serwera nie został zaakceptowany (UnknownIssuer).",
            ),
            ("operation timed out", "Serwer nie odpowiedział na czas."),
            // What nobody knows stays, a number that is no error of the system too.
            ("Plik „a (os error x)”", "Plik „a (os error x)”"),
            ("(os error 99999999999)", "(os error 99999999999)"),
            (
                "a.png\nNo such file or directory (os error 2)\n\nb.png\nPermission denied (os error 13)",
                "a.png\nPlik lub folder nie istnieje.\n\nb.png\nSystem nie pozwala na dostęp.",
            ),
            ("", ""),
        ] {
            assert_eq!(plain(said), sentence);
        }
        let error = ApiError::Status(502);
        assert_eq!(
            unreachable("https://x.example", &error),
            "Nie udało się połączyć z https://x.example: Serwer odpowiedział błędem 502 (Bad Gateway)."
        );
        // In English as .NET has it.
        set_thread_language(Some(Language::English));
        assert_eq!(reason(&error), error.to_string());
        set_thread_language(None);
    }

    /// A real refusal and a real name that is nowhere, through the client the app uses.
    #[tokio::test]
    async fn a_server_that_is_not_there_is_said_plainly() {
        set_thread_language(Some(Language::English));
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let client = crate::components::net::file_client().unwrap();
        let refused = client.get(format!("http://127.0.0.1:{port}/")).send();
        assert_eq!(
            web(refused.await.unwrap_err()),
            t(port::ProblemServerRefused)
        );
        let nowhere = std::net::ToSocketAddrs::to_socket_addrs("no such name:80");
        assert_eq!(
            plain(&nowhere.err().unwrap().to_string()),
            t(port::ProblemServerNotFound)
        );
        set_thread_language(None);
    }

    #[test]
    fn refusals_name_the_fix() {
        set_thread_language(Some(Language::English));
        let taken = ApiError::Refused {
            status: 409,
            detail: "That code is taken.".into(),
            reason: Some("code-taken".into()),
        };
        assert_eq!(
            short_link_refusal(&taken),
            format!(
                "{}\nThat code is taken.",
                t(uploaders::Modlight_Address_taken)
            )
        );
        let odd = ApiError::Refused {
            status: 418,
            detail: String::new(),
            reason: Some("teapot".into()),
        };
        assert!(short_link_refusal(&odd).contains("418"));
        assert_eq!(
            upload_refusal(507, None),
            t(uploaders::Modlight_Out_of_space)
        );
        assert_eq!(
            sign_in_failure(&SignInFailure::Denied(Some("x".into()))),
            format(t(s::ModlightSignIn_DeniedWithReason), &[Arg::from("x")])
        );
        let (title, _, sign_in) = library_failure(&ApiError::Unauthorized, "h");
        assert_eq!(title, t(s::MySpace_TokenRejected));
        assert!(sign_in);
        // Locked files are not a refused token: no sign-in is offered.
        let (title, detail, sign_in) =
            library_failure(&ApiError::Locked(modlight_api::FilesLocked::default()), "h");
        assert_eq!(title, t(port::VaultFilesLocked));
        assert_eq!(detail, t(port::VaultFilesLockedDetail));
        assert!(!sign_in);
        set_thread_language(None);
    }
}
