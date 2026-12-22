//! One `adb shell` line that asks a device several things at once. Each `adb shell` costs a round
//! trip of its own, and the parts mostly wait on different services of the device, so one line that
//! runs them side by side takes about as long as its slowest part.

use std::fmt::Write;

/// What starts the line that holds a part's answer: then come the part's number, its exit status,
/// and each line it printed after a [`BREAK`].
const MARK: &str = "@@devlab";

/// What stands for a line's start in an answer. No part prints one.
const BREAK: char = '|';

/// The shell line that runs `parts` side by side and prints one line for each, in the order they
/// end. A part's answer is one line, written whole, so that none is torn by another's.
pub fn side_by_side(parts: &[&str]) -> String {
    let mut line = String::new();
    for (n, part) in parts.iter().enumerate() {
        let _ = write!(
            line,
            "(o=$({part}); s=$?; set -f; IFS='\n'; set -- $o; IFS='{BREAK}'; echo \"{MARK} {n} $s{BREAK}$*\") & "
        );
    }
    line + "wait"
}

/// What each of the `count` parts of a [`side_by_side`] line printed, its empty lines left out,
/// from the line's output `out` (none: adb failed). None for a part that failed or never answered,
/// as for an `adb shell` of its own that failed.
pub fn answers(out: Option<&str>, count: usize) -> Vec<Option<String>> {
    let mut answers = vec![None; count];
    for (n, status, text) in out.unwrap_or_default().lines().filter_map(answer) {
        if let Some(answer) = answers.get_mut(n)
            && status == 0
        {
            *answer = Some(text.replace(BREAK, "\n"));
        }
    }
    answers
}

/// The part, its exit status and its text, of the line that holds a part's answer.
fn answer(line: &str) -> Option<(usize, i32, &str)> {
    let (head, text) = line.strip_prefix(MARK)?.split_once(BREAK)?;
    let (n, status) = head.trim().split_once(' ')?;
    Some((n.parse().ok()?, status.parse().ok()?, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_part_keeps_its_own_output_and_a_failed_or_missing_one_reads_as_none() {
        let line = side_by_side(&[
            "echo a; echo '  * b'",
            "echo lost; false",
            "true",
            "printf c",
        ]);
        let ran = std::process::Command::new("sh")
            .args(["-c", &line])
            .output()
            .unwrap();
        let out = String::from_utf8(ran.stdout).unwrap();

        assert_eq!(
            answers(Some(&out), 5),
            [
                Some("a\n  * b".to_owned()),
                None,
                Some(String::new()),
                Some("c".to_owned()),
                None
            ]
        );
        assert_eq!(answers(None, 2), [None, None]);
        // adb was cut off within the second part's answer.
        assert_eq!(
            answers(Some("noise\n@@devlab 0 0|x\n@@devl"), 2),
            [Some("x".to_owned()), None]
        );
    }
}
