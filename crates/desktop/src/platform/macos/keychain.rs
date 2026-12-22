//! Existing, local-only generic passwords. First creation is explicitly
//! device-bound; updates replace just the data and preserve the access policy.
use crate::services::vault::{Credentials, SERVICE, Vault};
use andthen_application::ai::service::Book;
use core_foundation::{
    base::TCFType,
    boolean::CFBoolean,
    data::CFData,
    dictionary::CFDictionary,
    string::{CFString, CFStringRef},
};
use security_framework::passwords::{
    PasswordOptions, delete_generic_password_options, generic_password,
};
use security_framework_sys::{
    access_control::kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
    base::errSecItemNotFound,
    item::{
        kSecAttrAccount, kSecAttrService, kSecAttrSynchronizable, kSecClass,
        kSecClassGenericPassword, kSecValueData,
    },
    keychain_item::{SecItemAdd, SecItemUpdate},
};
use uuid::Uuid;

// The locked security-framework-sys exposes the accessibility value but
// omits its dictionary key. Both are immutable Security framework constants.
#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecAttrAccessible: CFStringRef;
}

pub(super) fn bind() {
    if let Some(book) = Book::desktop() {
        let _ = book.bind(Box::new(Vault::new(Keychain)));
    }
}

pub(super) struct Keychain;
fn options(account: &str) -> PasswordOptions {
    let mut options = PasswordOptions::new_generic_password(SERVICE, account);
    options.set_access_synchronized(Some(false));
    options
}

impl Credentials for Keychain {
    fn account(id: Uuid, endpoint: &str) -> String {
        format!("{} {endpoint}", id.to_string().to_ascii_uppercase())
    }

    fn read(&self, account: &str) -> Result<Option<Vec<u8>>, ()> {
        match generic_password(options(account)) {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.code() == errSecItemNotFound => Ok(None),
            Err(_) => Err(()),
        }
    }

    fn replace(&mut self, account: &str, value: Option<&[u8]>) -> bool {
        let Some(value) = value else {
            return delete_generic_password_options(options(account))
                .map_or_else(|error| error.code() == errSecItemNotFound, |_| true);
        };
        // SAFETY: only borrow static CFString constants under the get rule.
        // Both dictionaries own their entries until the synchronous
        // SecItem operation returns. Never request an object from SecItemAdd.
        unsafe {
            let name = |key| CFString::wrap_under_get_rule(key);
            let mut query = vec![
                (name(kSecClass), name(kSecClassGenericPassword).as_CFType()),
                (name(kSecAttrService), CFString::new(SERVICE).as_CFType()),
                (name(kSecAttrAccount), CFString::new(account).as_CFType()),
                (
                    name(kSecAttrSynchronizable),
                    CFBoolean::from(false).as_CFType(),
                ),
            ];
            let change = (name(kSecValueData), CFData::from_buffer(value).as_CFType());
            let status = SecItemUpdate(
                CFDictionary::from_CFType_pairs(&query).as_concrete_TypeRef(),
                CFDictionary::from_CFType_pairs(std::slice::from_ref(&change))
                    .as_concrete_TypeRef(),
            );
            if status != errSecItemNotFound {
                return status == 0;
            }
            query.push((
                name(kSecAttrAccessible),
                name(kSecAttrAccessibleWhenUnlockedThisDeviceOnly).as_CFType(),
            ));
            query.push(change);
            SecItemAdd(
                CFDictionary::from_CFType_pairs(&query).as_concrete_TypeRef(),
                std::ptr::null_mut(),
            ) == 0
        }
    }
}
