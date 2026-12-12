use std::io::IsTerminal;
use std::sync::Arc;

use indicatif::{MultiProgress, ProgressBar, ProgressDrawTarget, ProgressStyle};
use tml_workshop::ProgressCallback;

/// 端末にだけ進捗を出す場合の進行表示。
///
/// stderr が端末でない場合と `--no-progress` 指定時は何も描画しない。
/// 複数の bar は 1 つの [`MultiProgress`] にまとめて描画する。
pub struct Progress {
    enabled: bool,
    multi: MultiProgress,
}

impl Progress {
    /// stderr が端末で、`quiet` が偽のときだけ描画する。
    pub fn new(quiet: bool) -> Self {
        Self::with_terminal(quiet, std::io::stderr().is_terminal())
    }

    /// 端末判定を外から与える（テスト用）。
    pub fn with_terminal(quiet: bool, is_terminal: bool) -> Self {
        let enabled = !quiet && is_terminal;
        let target = if enabled {
            ProgressDrawTarget::stderr_with_hz(10)
        } else {
            ProgressDrawTarget::hidden()
        };
        Self {
            enabled,
            multi: MultiProgress::with_draw_target(target),
        }
    }

    #[cfg(test)]
    fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// 経過時間だけが進む spinner。長時間待つ処理の前に作る。
    pub fn spinner(&self, message: &'static str) -> Spinner {
        if !self.enabled {
            return Spinner(None);
        }

        let bar = self.multi.add(ProgressBar::new_spinner());
        bar.set_style(
            ProgressStyle::with_template("{spinner:.cyan} {msg} [{elapsed_precise}]")
                .unwrap()
                .tick_chars("⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏ "),
        );
        bar.set_message(message);
        bar.enable_steady_tick(std::time::Duration::from_millis(100));
        Spinner(Some(bar))
    }

    /// バイト数表示の bar。`total` が 0 のときは spinner と同じ見た目になる。
    pub fn bar(&self, total: u64, message: &'static str) -> ProgressBar {
        if !self.enabled {
            return ProgressBar::with_draw_target(None, ProgressDrawTarget::hidden());
        }

        let bar = self.multi.add(ProgressBar::new(total));
        bar.set_style(
            ProgressStyle::with_template(
                "{spinner:.cyan} {msg} [{wide_bar:.cyan/blue}] {bytes}/{total_bytes} ({percent}%) {eta}",
            )
            .unwrap()
            .progress_chars("=>-"),
        );
        bar.set_message(message);
        bar.enable_steady_tick(std::time::Duration::from_millis(100));
        bar
    }

    /// 取得量を `bar` に流すコールバック。
    ///
    /// 書込み量は `dest` 側で数えるため、`on_write_progress` は捨てる。
    pub fn fetch_callback(&self, bar: ProgressBar) -> Arc<dyn ProgressCallback> {
        Arc::new(FetchCallback { bar })
    }
}

struct FetchCallback {
    bar: ProgressBar,
}

impl ProgressCallback for FetchCallback {
    fn on_download_progress(&self, bytes: u64) {
        self.bar.inc(bytes);
    }

    fn on_decode_progress(&self, _bytes: u64) {}

    fn on_write_progress(&self, _bytes: u64) {}
}

/// [`Progress::spinner`] が返す進行表示。drop で消える。
pub struct Spinner(Option<ProgressBar>);

impl Spinner {
    /// 表示を消す。処理が終わったら呼ぶ。
    pub fn finish(mut self) {
        if let Some(bar) = self.0.take() {
            bar.finish_and_clear();
        }
    }

    /// 表示中のメッセージを差し替える。
    pub fn set_message(&self, message: impl Into<std::borrow::Cow<'static, str>>) {
        if let Some(bar) = &self.0 {
            bar.set_message(message);
        }
    }
}

impl Drop for Spinner {
    fn drop(&mut self) {
        if let Some(bar) = self.0.take() {
            bar.finish_and_clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_progress_draws_nothing() {
        let progress = Progress::with_terminal(true, true);
        assert!(!progress.is_enabled());
        assert!(progress.bar(10, "Downloading").is_hidden());
        progress.spinner("Connecting").finish();
    }

    #[test]
    fn progress_is_enabled_only_without_quiet_and_on_a_terminal() {
        assert!(Progress::with_terminal(false, true).is_enabled());
        assert!(!Progress::with_terminal(false, false).is_enabled());
        assert!(!Progress::with_terminal(true, true).is_enabled());
    }

    #[test]
    fn non_terminal_progress_draws_nothing() {
        let progress = Progress::with_terminal(false, false);
        assert!(progress.bar(10, "Downloading").is_hidden());
    }

    #[test]
    fn fetch_callback_advances_the_bar() {
        let progress = Progress::with_terminal(true, true);
        let bar = progress.bar(100, "Downloading");
        let callback = progress.fetch_callback(bar.clone());

        callback.on_download_progress(40);
        callback.on_download_progress(2);

        assert_eq!(bar.position(), 42);
    }
}
