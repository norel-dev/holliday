//! What the tools that run a process share: stopping it
//! along with what it started, and keeping its output
//! short.

use std::{collections::VecDeque, io, time::Duration};

use tokio::process::{Child, Command};

/// How often the output of a command that is still running
/// is reported.
pub(super) const REPORT_EVERY: Duration =
    Duration::from_secs(1);
/// The most output one report of a command that is still
/// running gives, or the tool's `max_output_bytes` if that
/// is less. A report shows what the command is doing: all
/// it wrote is in its result once it is over.
pub(super) const PROGRESS_BYTES: usize = 2_000;

/// A child in a process group of its own, which is killed
/// when this is dropped, so that what the child started is
/// stopped along with it. A child that was waited for has
/// ended, and what it left running is left alone.
#[derive(Debug)]
pub(super) struct GroupChild(pub(super) Child);

impl GroupChild {
    pub(super) fn spawn(
        command: &mut Command
    ) -> io::Result<GroupChild> {
        command
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .map(GroupChild)
    }
}

impl Drop for GroupChild {
    fn drop(&mut self) {
        // Not yet waited for, so the id is still this
        // child's and its group's.
        if let Some(group) = self
            .0
            .id()
            .and_then(|id| i32::try_from(id).ok())
        {
            // SAFETY: only sends a signal; a group that is
            // already gone is an error that is ignored.
            unsafe {
                libc::killpg(group, libc::SIGKILL);
            }
        }
    }
}

/// The start and the end of some output, with at most
/// `limit` bytes kept.
#[derive(Debug)]
pub(super) struct Excerpt {
    pub(super) limit:   usize,
    head:               Vec<u8>,
    tail:               VecDeque<u8>,
    /// How many bytes between the head and the tail were
    /// not kept.
    pub(super) omitted: usize,
}

impl Excerpt {
    pub(super) fn new(limit: usize) -> Excerpt {
        Excerpt {
            limit,
            head: Vec::new(),
            tail: VecDeque::new(),
            omitted: 0,
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.head.is_empty()
            && self.tail.is_empty()
            && self.omitted == 0
    }

    pub(super) fn push(
        &mut self,
        bytes: &[u8],
    ) {
        let room = (self.limit / 2)
            .saturating_sub(self.head.len());
        let (head, tail) =
            bytes.split_at(room.min(bytes.len()));
        self.head.extend_from_slice(head);
        self.tail.extend(tail);

        let over = self
            .tail
            .len()
            .saturating_sub(self.limit - self.limit / 2);
        self.tail.drain(..over);
        self.omitted += over;
    }

    pub(super) fn text(&self) -> String {
        let tail: Vec<u8> =
            self.tail.iter().copied().collect();
        if self.omitted == 0 {
            // Joined as bytes first, as a character may lie
            // across the two.
            return String::from_utf8_lossy(
                &[self.head.as_slice(), &tail].concat(),
            )
            .into_owned();
        }
        let (head, tail) = (
            String::from_utf8_lossy(&self.head),
            String::from_utf8_lossy(&tail),
        );
        format!(
            "{head}\n[... {} bytes of output left out ...]\n{tail}",
            self.omitted
        )
    }
}
