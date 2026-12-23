// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Resource limits and cooperative cancellation.
//!
//! Limits are enforced by `echan-core` *before* layout so a hostile document
//! cannot allocate unboundedly. `OperationControl` is the same contract used by
//! the GPUI integration: no process-global state.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Hard caps applied to an option document before layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceLimits {
    pub max_series: usize,
    pub max_points_per_series: usize,
    pub max_total_points: usize,
    pub max_string_len: usize,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            max_series: 256,
            max_points_per_series: 100_000,
            max_total_points: 1_000_000,
            max_string_len: 64 * 1024,
        }
    }
}

impl ResourceLimits {
    /// Interactive editor profile: tighter caps for live preview.
    pub fn interactive() -> Self {
        Self {
            max_series: 64,
            max_points_per_series: 10_000,
            max_total_points: 100_000,
            max_string_len: 16 * 1024,
        }
    }
}

/// Why an operation stopped early.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationError {
    DeadlineExceeded,
    Cancelled,
}

/// Deadline and cancellation token for one render operation.
#[derive(Debug, Clone, Default)]
pub struct OperationControl {
    deadline: Option<Instant>,
    cancel: Option<Arc<AtomicBool>>,
}

impl OperationControl {
    pub fn with_deadline_after(duration: Duration) -> Self {
        Self {
            deadline: Some(Instant::now() + duration),
            cancel: None,
        }
    }

    pub fn with_cancel_flag(flag: Arc<AtomicBool>) -> Self {
        Self {
            deadline: None,
            cancel: Some(flag),
        }
    }

    pub fn cancel(&self) {
        if let Some(flag) = &self.cancel {
            flag.store(true, Ordering::Relaxed);
        }
    }

    pub fn check(&self) -> Result<(), OperationError> {
        if let Some(flag) = &self.cancel
            && flag.load(Ordering::Relaxed)
        {
            return Err(OperationError::Cancelled);
        }
        if let Some(deadline) = self.deadline
            && Instant::now() >= deadline
        {
            return Err(OperationError::DeadlineExceeded);
        }
        Ok(())
    }
}
