//! Provider configuration plans. The platform owns URL parsing, credential
//! storage, rollback, and ID generation. No address or API key crosses this API.
use crate::whitespace;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    pub id: Uuid,
    pub name: String,
    pub context_characters: i64,
    pub max_images: i64,
}

#[derive(Deserialize)]
pub struct Service {
    pub id: Uuid,
    pub name: String,
    pub models: Vec<Model>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub service: Service,
    pub services: Vec<Service>,
    pub has_default: bool,
    pub endpoint_changed: bool,
    pub replace_key: bool,
}

#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum KeyPlan {
    Keep,
    Write,
    Move,
}

#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Update {
    pub invalid_name: bool,
    pub invalid_models: bool,
    pub reset_ids: Vec<usize>,
    pub make_default: bool,
    pub key: KeyPlan,
}

impl Change {
    pub fn plan(&self) -> Update {
        let service = &self.service;
        let previous = self.services.iter().find(|old| old.id == service.id);
        let invalid_name = service.name.trim_matches(whitespace).is_empty()
            || self
                .services
                .iter()
                .any(|old| old.id != service.id && old.name.nfc().eq(service.name.nfc()));
        let mut names = HashSet::new();
        let mut reset_ids = Vec::new();
        let mut invalid_models = service.models.is_empty();
        for (i, model) in service.models.iter().enumerate() {
            invalid_models |= model.name.trim_matches(whitespace).is_empty()
                || model.context_characters <= 0
                || model.max_images < 0
                || !names.insert(model.name.nfc().collect::<String>());
            if let Some(old) = previous.and_then(|s| s.models.iter().find(|m| m.id == model.id))
                && !model.name.nfc().eq(old.name.nfc())
            {
                reset_ids.push(i);
            }
        }
        Update {
            invalid_name,
            invalid_models,
            reset_ids,
            make_default: self.services.is_empty() && !self.has_default,
            // An endpoint change must also erase any stale credential at
            // the new address, even when no replacement key was entered.
            key: if self.endpoint_changed {
                KeyPlan::Move
            } else if self.replace_key {
                KeyPlan::Write
            } else {
                KeyPlan::Keep
            },
        }
    }
}

#[repr(u32)]
#[derive(Debug, Eq, PartialEq)]
pub enum Response {
    Ok,
    Redirect,
    Auth,
    Timeout,
    Request,
    Limit,
    DirectRejected,
    Unavailable,
}

pub fn andthen_http_response(status: isize, direct: bool) -> Response {
    match status {
        200..=299 => Response::Ok,
        300..=399 => Response::Redirect,
        401 | 403 => Response::Auth,
        408 | 504 => Response::Timeout,
        400 | 422 if direct => Response::DirectRejected,
        404 | 400 | 415 | 422 => Response::Request,
        429 => Response::Limit,
        _ => Response::Unavailable,
    }
}
