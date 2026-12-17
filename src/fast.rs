//! Early delivery only for consecutive, independently parsed matching headers.
//! The transport decoder still controls speech capture and recovers damaged bursts.
use sameold::{MessageHeader, SameReceiverEvent};

#[derive(Default)]
pub struct Matcher {
    candidate: Option<(String, u64)>,
    sent: Option<(String, u64)>,
}

impl Matcher {
    fn observe(&mut self, raw: &[u8], sample: u64, rate: u32) -> Option<MessageHeader> {
        let previous = self.candidate.take();
        // Receiver squelch may append noise bytes after the final dash.
        let ascii = raw.split(|b| !b.is_ascii()).next()?;
        let h = MessageHeader::new(std::str::from_utf8(ascii).ok()?).ok()?;
        let text = h.message();
        self.candidate = Some((text.to_owned(), sample));
        let (prior, when) = previous?;
        if prior != text
            || sample.saturating_sub(when) > 10 * u64::from(rate)
            || self.sent_recently(text, sample, rate)
        {
            return None;
        }
        self.sent = Some((text.to_owned(), sample));
        Some(h)
    }
    pub fn early(&mut self, event: &SameReceiverEvent, rate: u32) -> Option<MessageHeader> {
        self.observe(event.burst()?, event.input_sample_counter(), rate)
    }
    pub fn sent_recently(&self, text: &str, sample: u64, rate: u32) -> bool {
        self.sent.as_ref().is_some_and(|(last, when)| {
            last == text && sample.saturating_sub(*when) < 15 * u64::from(rate)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const A: &[u8] = b"ZCZC-WXR-RWT-006085+0015-0011200-LABTEST -";
    const B: &[u8] = b"ZCZC-WXR-RWT-006087+0015-0011200-LABTEST -";
    #[test]
    fn matching_pair_sends_once() {
        let mut m = Matcher::default();
        assert!(m.observe(A, 100, 100).is_none());
        assert!(m.observe(A, 300, 100).is_some());
        assert!(m.observe(A, 500, 100).is_none());
    }
    #[test]
    fn different_areas_do_not_agree() {
        let mut m = Matcher::default();
        m.observe(A, 100, 100);
        assert!(m.observe(B, 300, 100).is_none());
    }
    #[test]
    fn stale_and_invalid_bursts() {
        let mut m = Matcher::default();
        m.observe(A, 100, 100);
        assert!(m.observe(A, 1200, 100).is_none());
        assert!(m.observe(b"ZCZC-WXR", 1300, 100).is_none());
        assert!(m.observe(A, 1400, 100).is_none());
    }
}
