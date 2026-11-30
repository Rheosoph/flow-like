//! The metric set and cross-validation split shared by the Auto Ordinal and Ordinal Grid Search
//! nodes, so a family chosen by one and tuned by the other is judged by the same number.

#[cfg(feature = "execute")]
use flow_like_ordinal::{
    kendall_tau_b, linear_weighted_kappa, macro_mean_absolute_error, mean_absolute_rank_error,
    quadratic_weighted_kappa, spearman_rank_correlation,
};
#[cfg(feature = "execute")]
use flow_like_types::{Result, anyhow};
#[cfg(feature = "execute")]
use linfa::DatasetBase;
#[cfg(feature = "execute")]
use ndarray::{Array1, Array2, Axis};

pub(crate) const METRIC_QUADRATIC_KAPPA: &str = "Quadratic Kappa";
const METRIC_LINEAR_KAPPA: &str = "Linear Kappa";
const METRIC_MEAN_ABSOLUTE_RANK_ERROR: &str = "Mean Rank Error";
const METRIC_MACRO_MEAN_ABSOLUTE_ERROR: &str = "Macro Rank Error";
const METRIC_KENDALL_TAU_B: &str = "Kendall Tau-b";
const METRIC_SPEARMAN: &str = "Spearman";

pub(crate) const METRICS: [&str; 6] = [
    METRIC_QUADRATIC_KAPPA,
    METRIC_LINEAR_KAPPA,
    METRIC_MEAN_ABSOLUTE_RANK_ERROR,
    METRIC_MACRO_MEAN_ABSOLUTE_ERROR,
    METRIC_KENDALL_TAU_B,
    METRIC_SPEARMAN,
];

/// The metric a leaderboard or sweep is ranked by.
#[cfg(feature = "execute")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OrdinalMetric {
    QuadraticWeightedKappa,
    LinearWeightedKappa,
    MeanAbsoluteRankError,
    MacroMeanAbsoluteError,
    KendallTauB,
    SpearmanRankCorrelation,
}

#[cfg(feature = "execute")]
impl OrdinalMetric {
    pub(crate) fn parse(value: &str) -> Result<Self> {
        match value {
            METRIC_QUADRATIC_KAPPA => Ok(OrdinalMetric::QuadraticWeightedKappa),
            METRIC_LINEAR_KAPPA => Ok(OrdinalMetric::LinearWeightedKappa),
            METRIC_MEAN_ABSOLUTE_RANK_ERROR => Ok(OrdinalMetric::MeanAbsoluteRankError),
            METRIC_MACRO_MEAN_ABSOLUTE_ERROR => Ok(OrdinalMetric::MacroMeanAbsoluteError),
            METRIC_KENDALL_TAU_B => Ok(OrdinalMetric::KendallTauB),
            METRIC_SPEARMAN => Ok(OrdinalMetric::SpearmanRankCorrelation),
            other => Err(anyhow!(
                "Unknown metric `{other}`, expected one of: {}",
                METRICS.join(", ")
            )),
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            OrdinalMetric::QuadraticWeightedKappa => METRIC_QUADRATIC_KAPPA,
            OrdinalMetric::LinearWeightedKappa => METRIC_LINEAR_KAPPA,
            OrdinalMetric::MeanAbsoluteRankError => METRIC_MEAN_ABSOLUTE_RANK_ERROR,
            OrdinalMetric::MacroMeanAbsoluteError => METRIC_MACRO_MEAN_ABSOLUTE_ERROR,
            OrdinalMetric::KendallTauB => METRIC_KENDALL_TAU_B,
            OrdinalMetric::SpearmanRankCorrelation => METRIC_SPEARMAN,
        }
    }
}

/// Scores predictions under `metric`, returning the value **together with** the direction that
/// counts as an improvement.
///
/// Four of the six metrics are agreement measures where a higher value wins, while
/// `MeanAbsoluteRankError` and `MacroMeanAbsoluteError` are error measures where a lower value
/// wins. Ranking an error metric the wrong way round crowns the *worst* model and leaves a result
/// that looks entirely plausible, so the value and its direction are produced by one match and
/// handed out as a pair: no caller can obtain a score without also being handed the direction to
/// sort it by.
#[cfg(feature = "execute")]
pub(crate) fn score_predictions(
    metric: OrdinalMetric,
    predicted: &[usize],
    actual: &[usize],
    n_levels: usize,
) -> Result<(f64, bool)> {
    let (value, higher_is_better) = match metric {
        OrdinalMetric::QuadraticWeightedKappa => {
            (quadratic_weighted_kappa(predicted, actual, n_levels), true)
        }
        OrdinalMetric::LinearWeightedKappa => {
            (linear_weighted_kappa(predicted, actual, n_levels), true)
        }
        OrdinalMetric::MeanAbsoluteRankError => {
            (mean_absolute_rank_error(predicted, actual), false)
        }
        OrdinalMetric::MacroMeanAbsoluteError => (
            macro_mean_absolute_error(predicted, actual, n_levels),
            false,
        ),
        OrdinalMetric::KendallTauB => (kendall_tau_b(predicted, actual, n_levels), true),
        OrdinalMetric::SpearmanRankCorrelation => {
            (spearman_rank_correlation(predicted, actual, n_levels), true)
        }
    };
    let value = value.map_err(|err| anyhow!("Scoring with `{}` failed: {err}", metric.as_str()))?;
    Ok((value, higher_is_better))
}

/// Training dataset, validation features and the validation row indices of one CV fold.
#[cfg(feature = "execute")]
pub(crate) type FoldSplit = (
    DatasetBase<Array2<f64>, Array1<usize>>,
    Array2<f64>,
    Vec<usize>,
);

/// Materialises one cross-validation split from the shuffled row order.
#[cfg(feature = "execute")]
pub(crate) fn split_fold(
    features: &Array2<f64>,
    ranks: &Array1<usize>,
    indices: &[usize],
    fold: usize,
    fold_size: usize,
    cv_folds: usize,
) -> FoldSplit {
    let validation_start = fold * fold_size;
    // The last fold absorbs the remainder, so no row is dropped when the row count is not divisible
    // by the fold count.
    let validation_end = if fold == cv_folds - 1 {
        indices.len()
    } else {
        validation_start + fold_size
    };

    let validation_rows = &indices[validation_start..validation_end];
    let training_rows: Vec<usize> = indices
        .iter()
        .enumerate()
        .filter(|(position, _)| *position < validation_start || *position >= validation_end)
        .map(|(_, row)| *row)
        .collect();

    let training_features = features.select(Axis(0), &training_rows);
    let training_ranks: Array1<usize> = training_rows.iter().map(|row| ranks[*row]).collect();
    let validation_features = features.select(Axis(0), validation_rows);
    let validation_ranks: Vec<usize> = validation_rows.iter().map(|row| ranks[*row]).collect();

    (
        DatasetBase::new(training_features, training_ranks),
        validation_features,
        validation_ranks,
    )
}
