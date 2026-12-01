//! What bounds the work an uploader's expressions may cause: neither a hostile `.sxcu`
//! nor a hostile answer may hang the app, use up the stack or fill the memory.

use std::time::{Duration, Instant};

/// A `.sxcu` file or a pasted text.
pub const MAX_IMPORT_BYTES: usize = 1024 * 1024;

/// `CustomUploaders.json`.
pub const MAX_STORE_BYTES: u64 = 16 * 1024 * 1024;

/// How many uploaders are kept.
pub const MAX_UPLOADERS: usize = 1000;

/// The answer of a host.
pub const MAX_RESPONSE_BYTES: usize = 5 * 1024 * 1024;

/// A text that has to be in memory (an uploader that puts the text into its request).
pub const MAX_TEXT_BYTES: u64 = 64 * 1024 * 1024;

/// What one evaluated field may grow to.
pub const MAX_OUTPUT_BYTES: usize = 128 * 1024 * 1024;

/// What all fields of one request, or of one answer, may come to.
pub const MAX_REQUEST_BYTES: usize = 160 * 1024 * 1024;

/// How many parameters, headers or form fields an uploader may have (of each).
pub const MAX_PAIRS: usize = 200;

/// How many questions one run may ask, and how many texts it may show.
pub const MAX_QUESTIONS: usize = 10;
pub const MAX_OUTPUTS: usize = 5;

/// How many values `{select}` may offer, and how much of one is shown.
pub const MAX_CHOICES: usize = 1000;
pub const MAX_CHOICE_BYTES: usize = 1024;

/// The longest text an uploader may show, and the longest title or default of a question.
pub const MAX_SHOWN_BYTES: usize = 64 * 1024;
pub const MAX_TITLE_CHARS: usize = 100;

/// How long the fields of a request, or of an answer, may take to evaluate, without the
/// time a person takes to answer a question.
pub const EVALUATION_TIME: Duration = Duration::from_secs(30);

/// How deep `{...}` may nest.
pub const MAX_SYNTAX_DEPTH: usize = 64;

/// The longest run a name parser code may ask for (`%rn{n}`).
pub const MAX_NAME_CODE_LENGTH: u64 = 4096;

/// A regular expression.
pub const MAX_PATTERN_CHARS: usize = 16 * 1024;

/// The longest text a regular expression looks at.
pub const MAX_PATTERN_INPUT: usize = 1024 * 1024;

/// How long one regular expression may look.
pub const PATTERN_TIME: Duration = Duration::from_secs(10);

/// How long one path may be evaluated.
const PATH_TIME: Duration = Duration::from_secs(10);

/// How many steps one path may take.
const PATH_STEPS: usize = 2_000_000;

/// What a path (JSONPath, XPath) may still spend.
pub struct Budget {
    left: usize,
    until: Instant,
}

impl Default for Budget {
    fn default() -> Self {
        Budget {
            left: PATH_STEPS,
            until: Instant::now() + PATH_TIME,
        }
    }
}

impl Budget {
    pub fn spend(&mut self, steps: usize) -> Result<(), String> {
        let before = self.left / 1024;
        self.left = self
            .left
            .checked_sub(steps)
            .ok_or_else(|| "The path looks at too much of the response.".to_string())?;
        // The clock is read once in a thousand steps.
        if self.left / 1024 != before && Instant::now() > self.until {
            return Err("The path takes too long to evaluate.".into());
        }
        Ok(())
    }

    pub fn step(&mut self) -> Result<(), String> {
        self.spend(1)
    }
}
