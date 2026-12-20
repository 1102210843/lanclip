use crate::model::DeviceId;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransferDirection {
    Send,
    Receive,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransferPhase {
    Preparing,
    Transferring,
    Finalizing,
}

/// View data shared by the main window and tray. It never contains a clipboard body or file name.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TransferView {
    pub id: String,
    pub peer_id: DeviceId,
    pub peer_name: String,
    pub direction: TransferDirection,
    pub phase: TransferPhase,
    pub bytes_total: u64,
    pub bytes_done: u64,
    pub files_total: u32,
    pub files_done: u32,
}

impl TransferView {
    /// Active transfers are capped at 99: 100% is only reached after commit, which removes the item.
    pub fn percent(&self) -> Option<u8> {
        if self.phase == TransferPhase::Preparing {
            return None;
        }
        let raw = if self.bytes_total == 0 {
            if self.phase == TransferPhase::Finalizing {
                99
            } else {
                0
            }
        } else {
            ((self.bytes_done.min(self.bytes_total) as u128 * 100) / self.bytes_total as u128) as u8
        };
        Some(raw.min(99))
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProgressSummary {
    pub percent: Option<u8>,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub active_count: u32,
    pub preparing: bool,
}

/// All active transfers use confirmed/committed bytes. Preparing offers are excluded from the percentage.
pub fn summarize(transfers: &[TransferView]) -> ProgressSummary {
    let preparing = transfers
        .iter()
        .any(|t| t.phase == TransferPhase::Preparing);
    let known: Vec<&TransferView> = transfers
        .iter()
        .filter(|t| t.phase != TransferPhase::Preparing)
        .collect();
    let bytes_done: u64 = known.iter().map(|t| t.bytes_done.min(t.bytes_total)).sum();
    let bytes_total: u64 = known.iter().map(|t| t.bytes_total).sum();
    let percent = if preparing || known.is_empty() || bytes_total == 0 {
        None
    } else {
        Some((((bytes_done as u128 * 100) / bytes_total as u128) as u8).min(99))
    };
    ProgressSummary {
        percent,
        bytes_done,
        bytes_total,
        active_count: transfers.len() as u32,
        preparing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(id: &str, done: u64, total: u64, phase: TransferPhase) -> TransferView {
        TransferView {
            id: id.into(),
            peer_id: DeviceId([1; 16]),
            peer_name: "PC".into(),
            direction: TransferDirection::Send,
            phase,
            bytes_total: total,
            bytes_done: done,
            files_total: 1,
            files_done: 0,
        }
    }

    #[test]
    fn active_transfer_never_claims_one_hundred_percent() {
        assert_eq!(
            view("a", 100, 100, TransferPhase::Finalizing).percent(),
            Some(99)
        );
        assert_eq!(
            view("a", 0, 0, TransferPhase::Transferring).percent(),
            Some(0)
        );
        assert_eq!(
            view("a", 0, 0, TransferPhase::Finalizing).percent(),
            Some(99)
        );
    }

    #[test]
    fn aggregate_is_byte_weighted_and_preparing_suppresses_a_percentage() {
        let summary = summarize(&[
            view("a", 25, 100, TransferPhase::Transferring),
            view("b", 75, 100, TransferPhase::Transferring),
        ]);
        assert_eq!(summary.percent, Some(50));
        assert_eq!(summary.bytes_done, 100);
        let summary = summarize(&[
            view("a", 50, 100, TransferPhase::Transferring),
            view("b", 0, 0, TransferPhase::Preparing),
        ]);
        assert_eq!(summary.percent, None);
        assert!(summary.preparing);
        assert_eq!(summary.active_count, 2);
    }
}
