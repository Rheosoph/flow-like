//! Scheduler backends for managing cron and scheduled event triggers
//!
//! This module provides a unified abstraction over different scheduling systems:
//! - AWS EventBridge Scheduler
//! - Kubernetes CronJobs
//! - In-memory scheduler (for Docker Compose / local development)

mod cron_translator;
mod traits;

pub mod aws;
pub mod kubernetes;
pub mod memory;

pub use cron_translator::{offset_minute_step, standard_to_aws_cron};

pub use aws::{AwsEventBridgeConfig, AwsEventBridgeScheduler};
pub use kubernetes::{KubernetesConfig, KubernetesScheduler};
pub use memory::InMemoryScheduler;
pub use traits::{ScheduleInfo, SchedulerBackend, SchedulerError, SchedulerResult};

/// Normalize a Unix-style cron expression (5 or 6 fields) into the 7-field
/// form the `cron` crate requires (`sec min hour dom mon dow year`).
///
/// - 5-field (`min hour dom mon dow`)   -> prepend `0 ` for seconds, append ` *` for year.
/// - 6-field (`sec min hour dom mon dow`) -> append ` *` for year.
/// - 7-field is passed through unchanged.
pub fn normalize_cron_for_crate(expr: &str) -> String {
    let parts: Vec<&str> = expr.split_whitespace().collect();
    match parts.len() {
        5 => format!("0 {} *", parts.join(" ")),
        6 => format!("{} *", parts.join(" ")),
        _ => expr.to_string(),
    }
}

/// Validate a recurring cron expression and compute its next occurrence in
/// UTC. Shared by schedule validation and any store that projects a
/// "next run at" column from a cron expression.
pub fn next_cron_occurrence_utc(expr: &str) -> SchedulerResult<chrono::DateTime<chrono::Utc>> {
    use std::str::FromStr;

    let schedule = cron::Schedule::from_str(&normalize_cron_for_crate(expr))
        .map_err(|e| SchedulerError::InvalidCronExpression(e.to_string()))?;
    schedule.upcoming(chrono::Utc).next().ok_or_else(|| {
        SchedulerError::InvalidCronExpression(format!("cron expression '{expr}' never fires again"))
    })
}

const INTERVAL_SAMPLE: usize = 64;

/// Smallest gap in seconds between the next occurrences of a recurring cron expression, or
/// `None` when it does not parse or fires fewer than twice. Gaps are measured on the wall clock
/// of `timezone` so a daily schedule stays 24 h across a DST shift; where the wall clock stalls
/// or repeats (fall back) the elapsed time is used instead.
pub fn min_cron_interval_secs(expr: &str, timezone: &str) -> Option<i64> {
    let tz = timezone.parse::<chrono_tz::Tz>().unwrap_or(chrono_tz::UTC);
    min_cron_interval_secs_after(expr, chrono::Utc::now().with_timezone(&tz))
}

fn min_cron_interval_secs_after(expr: &str, start: chrono::DateTime<chrono_tz::Tz>) -> Option<i64> {
    use std::str::FromStr;

    let schedule = cron::Schedule::from_str(&normalize_cron_for_crate(expr)).ok()?;
    let fires: Vec<_> = schedule.after(&start).take(INTERVAL_SAMPLE).collect();
    fires
        .windows(2)
        .map(|pair| {
            let wall = (pair[1].naive_local() - pair[0].naive_local()).num_seconds();
            let elapsed = pair[1].timestamp() - pair[0].timestamp();
            wall.max(elapsed)
        })
        .min()
}

/// Scheduler provider type
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedulerProvider {
    /// AWS EventBridge Scheduler
    Aws,
    /// Kubernetes CronJobs
    Kubernetes,
    /// In-memory scheduler (for Docker Compose / local)
    Memory,
}

impl SchedulerProvider {
    /// Parse from string
    pub fn from_env_value(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "aws" | "eventbridge" => Self::Aws,
            "kubernetes" | "k8s" => Self::Kubernetes,
            _ => Self::Memory,
        }
    }
}

/// Create a scheduler backend based on the provider configuration
///
/// For AWS and Kubernetes providers with their features enabled,
/// this returns an in-memory scheduler as a fallback since they
/// require async initialization. Use the specific constructors instead:
/// - `AwsEventBridgeScheduler::from_env().await`
/// - `KubernetesScheduler::from_env().await`
pub fn create_scheduler(provider: SchedulerProvider) -> Box<dyn SchedulerBackend> {
    match provider {
        SchedulerProvider::Memory => Box::new(memory::InMemoryScheduler::new()),
        // AWS and K8s require async init, return memory as sync fallback
        _ => {
            tracing::warn!(
                provider = ?provider,
                "Scheduler requires async initialization, falling back to in-memory"
            );
            Box::new(memory::InMemoryScheduler::new())
        }
    }
}

/// Create a scheduler backend asynchronously
#[cfg(feature = "aws")]
pub async fn create_scheduler_async(
    provider: SchedulerProvider,
) -> Result<Box<dyn SchedulerBackend>, SchedulerError> {
    match provider {
        SchedulerProvider::Aws => Ok(Box::new(aws::AwsEventBridgeScheduler::from_env().await)),
        SchedulerProvider::Kubernetes => {
            #[cfg(feature = "kubernetes")]
            {
                Ok(Box::new(kubernetes::KubernetesScheduler::from_env().await?))
            }
            #[cfg(not(feature = "kubernetes"))]
            {
                tracing::warn!("Kubernetes feature not enabled, using in-memory scheduler");
                Ok(Box::new(memory::InMemoryScheduler::new()))
            }
        }
        SchedulerProvider::Memory => Ok(Box::new(memory::InMemoryScheduler::new())),
    }
}

#[cfg(all(feature = "kubernetes", not(feature = "aws")))]
pub async fn create_scheduler_async(
    provider: SchedulerProvider,
) -> Result<Box<dyn SchedulerBackend>, SchedulerError> {
    match provider {
        SchedulerProvider::Kubernetes => {
            Ok(Box::new(kubernetes::KubernetesScheduler::from_env().await?))
        }
        SchedulerProvider::Aws => {
            tracing::warn!("AWS feature not enabled, using in-memory scheduler");
            Ok(Box::new(memory::InMemoryScheduler::new()))
        }
        SchedulerProvider::Memory => Ok(Box::new(memory::InMemoryScheduler::new())),
    }
}

#[cfg(not(any(feature = "aws", feature = "kubernetes")))]
pub async fn create_scheduler_async(
    provider: SchedulerProvider,
) -> Result<Box<dyn SchedulerBackend>, SchedulerError> {
    if provider != SchedulerProvider::Memory {
        tracing::warn!(
            provider = ?provider,
            "Feature not enabled, using in-memory scheduler"
        );
    }
    Ok(Box::new(memory::InMemoryScheduler::new()))
}

#[cfg(test)]
mod interval_tests {
    use super::*;
    use chrono::TimeZone;
    use chrono_tz::Europe::Berlin;

    fn berlin(y: i32, mo: u32, d: u32, h: u32) -> chrono::DateTime<chrono_tz::Tz> {
        Berlin.with_ymd_and_hms(y, mo, d, h, 0, 0).unwrap()
    }

    #[test]
    fn minute_schedule_has_a_one_minute_gap() {
        let gap = min_cron_interval_secs_after("0 * * * * *", berlin(2026, 6, 1, 8));
        assert_eq!(gap, Some(60));
    }

    #[test]
    fn five_field_step_uses_its_step() {
        let gap = min_cron_interval_secs_after("*/5 * * * *", berlin(2026, 6, 1, 8));
        assert_eq!(gap, Some(300));
    }

    #[test]
    fn weekday_morning_schedule_is_daily() {
        let gap = min_cron_interval_secs_after("0 0 9 * * 1-5", berlin(2026, 6, 1, 8));
        assert_eq!(gap, Some(86_400));
    }

    #[test]
    fn daily_schedule_stays_24h_across_spring_forward() {
        let gap = min_cron_interval_secs_after("0 0 9 * * *", berlin(2026, 3, 20, 0));
        assert_eq!(gap, Some(86_400));
    }

    #[test]
    fn hourly_schedule_stays_one_hour_across_fall_back() {
        let gap = min_cron_interval_secs_after("0 0 * * * *", berlin(2026, 10, 24, 12));
        assert_eq!(gap, Some(3_600));
    }

    #[test]
    fn unparsable_expression_has_no_interval() {
        assert_eq!(min_cron_interval_secs("not a cron", "UTC"), None);
    }
}
