//! One private, one-way, one-record channel per protocol edge. Not a socket.
//! Closing an edge never needs a free queue slot. There is no partial record
//! buffering, allocation, blocking send, or unbounded retry inside a step.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Message {
    Armed,
    Grant,
    Drained,
    Aborted,
}

const SIZE: usize = 12;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Read {
    Pending,
    Record(Message),
    Eof,
    Invalid,
}

#[derive(Default)]
pub(super) struct Edge {
    queued: Option<[u8; SIZE]>,
    used: bool,
    closed: bool,
    invalid: bool,
}

impl Edge {
    pub(super) fn send(&mut self, attempt: u64, message: Message) -> bool {
        let mut frame = [0; SIZE];
        frame[..3].copy_from_slice(b"JG\x01");
        frame[3] = match message {
            Message::Armed => 1,
            Message::Grant => 2,
            Message::Drained => 3,
            Message::Aborted => 4,
        };
        frame[4..].copy_from_slice(&attempt.to_be_bytes());
        self.offer(&frame)
    }

    pub(super) fn offer(&mut self, bytes: &[u8]) -> bool {
        if self.closed {
            return false;
        }
        if self.used || bytes.len() != SIZE {
            self.invalid = true;
            self.close();
            return false;
        }
        self.used = true;
        let mut frame = [0; SIZE];
        frame.copy_from_slice(bytes);
        self.queued = Some(frame);
        true
    }

    pub(super) fn close(&mut self) {
        self.closed = true;
    }

    pub(super) fn closed(&self) -> bool {
        self.closed
    }

    pub(super) fn read(&mut self, attempt: u64) -> Read {
        if self.invalid {
            return Read::Invalid;
        }
        let Some(frame) = self.queued.take() else {
            return if self.closed {
                Read::Eof
            } else {
                Read::Pending
            };
        };
        if attempt == 0 || &frame[..3] != b"JG\x01" || frame[4..] != attempt.to_be_bytes() {
            return Read::Invalid;
        }
        match frame[3] {
            1 => Read::Record(Message::Armed),
            2 => Read::Record(Message::Grant),
            3 => Read::Record(Message::Drained),
            4 => Read::Record(Message::Aborted),
            _ => Read::Invalid,
        }
    }
}
