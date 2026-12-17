//! Feedback sink seam for the bridge host.

use sunrise_plugin_sdk::feedback::RecordingFeedbackSink;

pub(crate) fn new_feedback_sink() -> RecordingFeedbackSink {
    RecordingFeedbackSink::new()
}
