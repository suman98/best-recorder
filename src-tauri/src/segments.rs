//! Checkpoint (segment) model and the session manifest persisted next to the segment files.
//!
//! Every pause finalizes one segment into its own MP4. The manifest records order, trims and
//! status; it is written atomically after every change so completed checkpoints survive
//! crashes.

use crate::compositor::Layout;
use crate::error::{AppError, AppResult};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const MANIFEST_VERSION: u32 = 1;
pub const MIN_SEGMENT_SECS: f64 = 0.1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RecordingMode {
    Screen,
    Camera,
    Social,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SegmentStatus {
    /// Being captured right now.
    Recording,
    /// Capture finished, muxing audio/video.
    Processing,
    Ready,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutEvent {
    /// Seconds since the start of the segment.
    pub t: f64,
    pub layout: Layout,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Segment {
    pub id: String,
    /// 1-based capture number (stable, independent of the current order).
    pub number: u32,
    /// Final muxed file, relative to the session directory.
    pub file: String,
    pub thumbnail: Option<String>,
    /// Raw capture files, relative to the session directory.
    pub raw_video: String,
    pub raw_audio: Vec<String>,
    pub duration: f64,
    pub frames: u64,
    pub trim_start: f64,
    /// Absolute out-point in seconds (<= duration).
    pub trim_end: f64,
    pub status: SegmentStatus,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub layout_events: Vec<LayoutEvent>,
    /// Source-track metadata (relative path) when the checkpoint can be re-laid-out.
    #[serde(default)]
    pub tracks: Option<String>,
    /// The live-recorded composite, kept after the first re-render so it can be restored.
    #[serde(default)]
    pub original_file: Option<String>,
    #[serde(default)]
    pub original_layout_events: Option<Vec<LayoutEvent>>,
    /// Audio delay applied when muxing (camera lip-sync), milliseconds.
    #[serde(default)]
    pub audio_delay_ms: i32,
    /// Canvas this checkpoint was recorded at, when it differs from the session's: the mode
    /// (and so the canvas) may change while paused. None = the session canvas.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas: Option<Canvas>,
    /// Recording mode of this checkpoint, when it differs from the session's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<RecordingMode>,
}

impl Segment {
    pub fn trimmed_duration(&self) -> f64 {
        (self.trim_end - self.trim_start).max(0.0)
    }
}

impl SessionManifest {
    /// Canvas a checkpoint was recorded at.
    pub fn canvas_of(&self, seg: &Segment) -> Canvas {
        seg.canvas.unwrap_or(self.canvas)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Canvas {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionManifest {
    pub version: u32,
    pub id: String,
    pub title: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub mode: RecordingMode,
    pub canvas: Canvas,
    pub fps: u32,
    pub segments: Vec<Segment>,
}

impl SessionManifest {
    pub fn new(id: String, mode: RecordingMode, canvas: Canvas, fps: u32) -> Self {
        let now = Utc::now();
        Self {
            version: MANIFEST_VERSION,
            title: format!("Recording {}", chrono::Local::now().format("%Y-%m-%d %H:%M")),
            id,
            created_at: now,
            updated_at: now,
            mode,
            canvas,
            fps,
            segments: Vec::new(),
        }
    }

    pub fn segment(&self, id: &str) -> AppResult<&Segment> {
        self.segments.iter().find(|s| s.id == id).ok_or_else(|| AppError::NotFound(format!("segment {id}")))
    }

    pub fn segment_mut(&mut self, id: &str) -> AppResult<&mut Segment> {
        self.segments.iter_mut().find(|s| s.id == id).ok_or_else(|| AppError::NotFound(format!("segment {id}")))
    }

    pub fn next_number(&self) -> u32 {
        self.segments.iter().map(|s| s.number).max().unwrap_or(0) + 1
    }

    /// Remove a segment from the timeline and return it (caller deletes its files).
    pub fn remove_segment(&mut self, id: &str) -> AppResult<Segment> {
        let idx = self.segments.iter().position(|s| s.id == id).ok_or_else(|| AppError::NotFound(format!("segment {id}")))?;
        if self.segments[idx].status == SegmentStatus::Recording {
            return Err(AppError::InvalidState("cannot delete the segment that is currently recording".into()));
        }
        Ok(self.segments.remove(idx))
    }

    /// Reorder segments. `order` must be a permutation of the current segment ids.
    pub fn reorder(&mut self, order: &[String]) -> AppResult<()> {
        if order.len() != self.segments.len() {
            return Err(AppError::msg("reorder must list every segment exactly once"));
        }
        let mut next = Vec::with_capacity(order.len());
        for id in order {
            let idx = self
                .segments
                .iter()
                .position(|s| &s.id == id)
                .ok_or_else(|| AppError::NotFound(format!("segment {id}")))?;
            if next.iter().any(|s: &Segment| &s.id == id) {
                return Err(AppError::msg("duplicate id in reorder"));
            }
            next.push(self.segments[idx].clone());
        }
        // The segment being recorded must stay last so resume appends correctly.
        if let Some(pos) = next.iter().position(|s| s.status == SegmentStatus::Recording) {
            if pos != next.len() - 1 {
                return Err(AppError::InvalidState("the active segment must remain last".into()));
            }
        }
        self.segments = next;
        Ok(())
    }

    pub fn trim(&mut self, id: &str, start: f64, end: f64) -> AppResult<()> {
        let seg = self.segment_mut(id)?;
        if seg.status != SegmentStatus::Ready {
            return Err(AppError::InvalidState("only finished segments can be trimmed".into()));
        }
        let start = start.max(0.0);
        let end = end.min(seg.duration);
        if !(start.is_finite() && end.is_finite()) || end - start < MIN_SEGMENT_SECS {
            return Err(AppError::msg(format!("trim must keep at least {MIN_SEGMENT_SECS}s")));
        }
        seg.trim_start = start;
        seg.trim_end = end;
        Ok(())
    }

    /// Segments that make it into the final video, in timeline order.
    pub fn retained(&self) -> Vec<&Segment> {
        self.segments
            .iter()
            .filter(|s| s.status == SegmentStatus::Ready && s.trimmed_duration() >= MIN_SEGMENT_SECS)
            .collect()
    }

    #[cfg(test)]
    pub fn total_duration(&self) -> f64 {
        self.retained().iter().map(|s| s.trimmed_duration()).sum()
    }
}

/// Atomically write the manifest (write temp file, fsync, rename).
pub fn save_manifest(dir: &Path, m: &SessionManifest) -> AppResult<()> {
    let tmp = dir.join("manifest.json.tmp");
    let data = serde_json::to_vec_pretty(m)?;
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&data)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, dir.join("manifest.json"))?;
    Ok(())
}

pub fn load_manifest(dir: &Path) -> AppResult<SessionManifest> {
    let data = std::fs::read(dir.join("manifest.json"))?;
    Ok(serde_json::from_slice(&data)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(id: &str, n: u32, dur: f64, status: SegmentStatus) -> Segment {
        Segment {
            id: id.into(),
            number: n,
            file: format!("{id}.mp4"),
            thumbnail: None,
            raw_video: String::new(),
            raw_audio: vec![],
            duration: dur,
            frames: (dur * 30.0) as u64,
            trim_start: 0.0,
            trim_end: dur,
            status,
            error: None,
            created_at: Utc::now(),
            layout_events: vec![],
            tracks: None,
            original_file: None,
            original_layout_events: None,
            audio_delay_ms: 0,
            canvas: None,
            mode: None,
        }
    }

    fn manifest() -> SessionManifest {
        let mut m = SessionManifest::new("s".into(), RecordingMode::Screen, Canvas { width: 1920, height: 1080 }, 30);
        m.segments = vec![
            seg("a", 1, 3.0, SegmentStatus::Ready),
            seg("b", 2, 2.0, SegmentStatus::Ready),
            seg("c", 3, 4.0, SegmentStatus::Ready),
        ];
        m
    }

    #[test]
    fn delete_and_retain_order() {
        let mut m = manifest();
        m.remove_segment("b").unwrap();
        let ids: Vec<_> = m.retained().iter().map(|s| s.id.clone()).collect();
        assert_eq!(ids, vec!["a", "c"]);
        assert_eq!(m.total_duration(), 7.0);
        assert_eq!(m.next_number(), 4);
    }

    #[test]
    fn reorder_validates_permutation() {
        let mut m = manifest();
        assert!(m.reorder(&["a".into(), "b".into()]).is_err());
        assert!(m.reorder(&["a".into(), "a".into(), "b".into()]).is_err());
        m.reorder(&["c".into(), "a".into(), "b".into()]).unwrap();
        assert_eq!(m.segments[0].id, "c");
    }

    #[test]
    fn active_segment_cannot_be_deleted_or_moved() {
        let mut m = manifest();
        m.segments.push(seg("d", 4, 0.0, SegmentStatus::Recording));
        assert!(m.remove_segment("d").is_err());
        assert!(m.reorder(&["d".into(), "a".into(), "b".into(), "c".into()]).is_err());
        assert!(m.retained().iter().all(|s| s.id != "d"));
    }

    #[test]
    fn trim_bounds() {
        let mut m = manifest();
        m.trim("a", 0.5, 2.5).unwrap();
        assert_eq!(m.segment("a").unwrap().trimmed_duration(), 2.0);
        assert!(m.trim("a", 2.0, 2.05).is_err());
        m.trim("a", -1.0, 99.0).unwrap();
        assert_eq!(m.segment("a").unwrap().trim_end, 3.0);
    }

    #[test]
    fn manifest_roundtrip_atomic() {
        let dir = std::env::temp_dir().join(format!("mero-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let m = manifest();
        save_manifest(&dir, &m).unwrap();
        assert_eq!(load_manifest(&dir).unwrap(), m);
        std::fs::remove_dir_all(dir).ok();
    }
}
