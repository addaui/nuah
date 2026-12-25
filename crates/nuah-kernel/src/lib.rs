// SPDX-License-Identifier: Apache-2.0
//! Nuah kernel v2: plugin-agnostic machinery. It knows nothing about any app.
//!
//! Documentation lives at <https://docs.addaui.com/nuah/>; start with the Architecture overview.

pub mod agreement;
pub mod budget;
pub mod change;
pub mod cleanup;
pub mod contract;
pub mod core;
pub mod db;
pub mod declaration;
pub mod delegation;
pub mod describe;
pub mod error;
mod evidence;
pub mod face;
pub mod guarantees;
mod hush;
pub mod inspection;
pub mod lock;
pub mod manifest;
pub mod person_settings;
pub mod pipeline;
pub mod plugin;
pub mod points;
pub mod ports;
pub mod protection;
pub mod pulse;
pub mod quota;
pub mod references;
pub mod rehearsal;
pub mod resolver;
pub mod schema;
pub mod setup;
pub mod standins;
pub mod strict_json;
pub mod telemetry;
pub mod text;
pub mod upgrade;
pub mod values;

pub use crate::agreement::{
    check_cases, BoundImport, Contract, ContractCase, ContractOperation, Implements, Import,
    Maturity, Misfit, Partner, Provider, Unfit,
};
pub use crate::budget::{Budget, OperationLimits, WorkLimits};
pub use crate::change::{Approval, ChangePolicy};
pub use crate::cleanup::{
    Blocker, Candidate, Cleanup, Dataset, Done, Removal, Scope, Storage, Waste, CLEANUP_MOST,
    CLEANUP_VALID,
};
pub use crate::core::{Core, Services};
pub use crate::db::*;
pub use crate::declaration::{
    newer, review, version_range, Cancel, Effects, Recovery, Retry, MANIFEST_VERSION,
};
pub use crate::delegation::{Cause, Delegation, NewDelegation};
pub use crate::error::{Category, Error, Result};
pub use crate::evidence::Contribution;
pub use crate::face::{
    Area, Destination, Draws, FaceGap, FaceOffers, Opener, OpenerChoice, Opening, ResourceRef,
    SlotOffer,
};
pub use crate::inspection::{
    composition, ArchitectureSnapshot, Basis, Direction, Evidence, Inspection, NodeKind, Relation,
    Sight,
};
pub use crate::lock::{Installed, Lock, LockedPlugin, LockedProgram, Origin, Releases};
pub use crate::manifest::*;
pub use crate::person_settings::{drawn_by, DrawnBy};
pub use crate::pipeline::{CallRequest, CallResponse};
pub use crate::plugin::*;
pub use crate::points::{OnFailure, PointChoice, PointLimits, Purpose};
pub use crate::ports::*;
pub use crate::protection::{Protection, Protections, Suspended};
pub use crate::pulse::{PulseBatch, PulseEvent, PulseSignal};
pub use crate::quota::{Limit, Most, SettingOr};
pub use crate::references::{
    Coverage, Extracts, Information, Lifecycle, RefDecl, RefKind, Reference,
};
pub use crate::resolver::*;
pub use crate::strict_json::strict_json;
pub use crate::telemetry::{
    Check, ErrorInfo, Health, HeartbeatAdapter, Kind, Level, LogAdapter, MetricAdapter, Metrics,
    Record, Series, Snapshot, Span, TelemetrySettings, TraceAdapter,
};
pub use crate::values::{given, Bytes, Decimal, Int64, Uint64};
