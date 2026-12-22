//! Registration, material matching, and execution of a single operation.
pub(crate) mod catalog;
mod commands;
pub(crate) mod execution;
pub(crate) mod export;
pub(crate) mod processors;
use crate::{
    content::{self, media, *},
    delivery::Batch,
    library::publish,
    operations::execution::Admission,
    script::Cancellation,
    workspace::tasks::{runtime, *},
};
use andthen_core::ActionParameter;
pub use andthen_core::operation::*;
use andthen_storage::live::Live;
pub use catalog::{Arguments, Binding, Choice, Context, Definition, Processor, Trial};
pub use commands::Devices;
pub use media::{Orientation, Transform};
pub use processors::{ImageOperand, Input, Operand, Product};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};
use uuid::Uuid;
