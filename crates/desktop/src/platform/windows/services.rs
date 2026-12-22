use super::{System, label};
use crate::{
    platform::input::{ClipboardContent, ClipboardSource, ContentKind},
    services::vault::{Credentials, Vault, target},
};
use andthen_application::ai::service::Book;
use std::ptr::null_mut;
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::{ERROR_NOT_FOUND, GetLastError},
    Security::Credentials::{
        CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW,
        CredDeleteW, CredFree, CredReadW, CredWriteW,
    },
};

pub(crate) fn clipboard_text() -> Option<String> {
    let seq = System.sequence().ok()?;
    match System.read(seq, ContentKind::PlainText).ok()? {
        ClipboardContent::Text(text) => Some(text),
        _ => None,
    }
}

pub(crate) fn bind_services() {
    if let Some(book) = Book::desktop() {
        // One vault per book. A second bind leaves the original journal in place.
        let _ = book.bind(Box::new(Vault::new(WindowsCredentials)));
    }
}

pub(crate) fn credential(id: Uuid, endpoint: &str) -> Result<String, String> {
    let issue = || {
        label(
            "无法读取 Windows 凭据，请检查访问权限。",
            "Can’t read Windows credentials. Check access permissions.",
        )
        .to_owned()
    };
    let bytes = WindowsCredentials
        .read(&target(id, endpoint))
        .map_err(|_| issue())?
        .unwrap_or_default();
    String::from_utf8(bytes).map_err(|_| issue())
}

struct WindowsCredentials;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

impl Credentials for WindowsCredentials {
    fn account(id: Uuid, endpoint: &str) -> String {
        target(id, endpoint)
    }
    fn read(&self, key: &str) -> Result<Option<Vec<u8>>, ()> {
        let mut raw = null_mut();
        // SAFETY: the target is a bounded application-generated name, and the
        // output pointer is initialized only on success. Never enumerate keys.
        if unsafe { CredReadW(wide(key).as_ptr(), CRED_TYPE_GENERIC, 0, &mut raw) } == 0 {
            return if unsafe { GetLastError() } == ERROR_NOT_FOUND {
                Ok(None)
            } else {
                Err(())
            };
        }
        // SAFETY: on success the credential and its blob form a single
        // allocation. Copy our application-defined UTF-8 blob before CredFree.
        let credential = unsafe { raw.as_ref() }.ok_or(())?;
        let n = credential.CredentialBlobSize;
        let result = if n == 0 {
            Ok(Some(vec![]))
        } else if n > CRED_MAX_CREDENTIAL_BLOB_SIZE || credential.CredentialBlob.is_null() {
            Err(())
        } else {
            Ok(Some(
                unsafe { std::slice::from_raw_parts(credential.CredentialBlob, n as usize) }
                    .to_vec(),
            ))
        };
        unsafe { CredFree(raw.cast()) };
        result
    }

    fn replace(&mut self, key: &str, value: Option<&[u8]>) -> bool {
        let mut name = wide(key);
        let Some(secret) = value else {
            // SAFETY: only delete this app's exact generic credential. Treat
            // a missing value as a successful idempotent deletion.
            return unsafe {
                CredDeleteW(name.as_ptr(), CRED_TYPE_GENERIC, 0) != 0
                    || GetLastError() == ERROR_NOT_FOUND
            };
        };
        if secret.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize {
            return false;
        }
        let mut user = wide("AndThen");
        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: name.as_mut_ptr(),
            UserName: user.as_mut_ptr(),
            CredentialBlob: secret.as_ptr().cast_mut(),
            CredentialBlobSize: secret.len() as u32,
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..Default::default()
        };
        // SAFETY: CredWriteW treats the structure and its blob as input only.
        // Both UTF-16 strings and the byte slice remain live through the call.
        unsafe { CredWriteW(&credential, 0) != 0 }
    }
}
