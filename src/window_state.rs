// The state a window reports for being maximized or minimized.
//
// A platform answers what the window manager did, not what the application asked for: a tiling
// compositor opens a new window tiled and reports it as maximized, and GTK passes that report on
// as if the window had asked for it. Such a report must not become the answer, because a toggle
// button that reads it asks for the opposite of what the user wants and nothing can happen.
//
// So the tracker keeps the requested state as the answer, and adopts a platform report as a real
// transition only once the window has settled on screen: after that, a change can only have come
// from the user (or a window manager restoring the window), which the application has to see.

/// One reported on/off state: what the window asked for, and what the platform said.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RequestedState {
    /// What the getters report.
    requested: bool,
    /// The last value the platform reported, `None` before the first report.
    observed: Option<bool>,
    /// Whether the initial state the platform put the window in has been passed.
    settled: bool,
}

impl RequestedState {
    /// A state that starts at `requested`, which is what the constructor asked for.
    pub(crate) const fn new(requested: bool) -> Self {
        Self {
            requested,
            observed: None,
            settled: false,
        }
    }

    /// The state to report: what the window asked for, or the last real transition since.
    pub(crate) const fn get(&self) -> bool {
        self.requested
    }

    /// The application asked for a state. This is the answer from now on, before the platform has
    /// answered: a window manager is allowed to take its time.
    pub(crate) fn request(&mut self, value: bool) {
        self.requested = value;
    }

    /// The platform reported the state it put the window in.
    ///
    /// Until the window settles, every report belongs to the state it was created in, so it only
    /// becomes the baseline. Afterwards, a report that differs from the previous one is a
    /// transition and is adopted; a report that repeats the previous one is not allowed to undo a
    /// request the platform has not answered yet.
    pub(crate) fn observe(&mut self, value: bool) {
        let previous = self.observed.replace(value);

        if !self.settled {
            return;
        }

        if previous.is_some_and(|previous| previous != value) {
            self.requested = value;
        }
    }

    /// The window is on screen with its initial state reported: from here on, reports are
    /// transitions.
    pub(crate) fn settle(&mut self) {
        self.settled = true;
    }
}

#[cfg(test)]
mod tests {
    use super::RequestedState;

    #[test]
    fn the_initial_tiled_state_is_not_a_request() {
        // What a tiling compositor reports for a window nobody maximized.
        let mut state = RequestedState::new(false);

        state.observe(true);
        state.settle();

        assert!(!state.get(), "a compositor-forced tiled window is not maximized");
    }

    #[test]
    fn a_report_after_the_settle_is_a_transition() {
        let mut state = RequestedState::new(false);

        state.observe(false);
        state.settle();
        state.observe(true);

        assert!(state.get(), "the user maximized the window");

        state.observe(false);

        assert!(!state.get(), "the user restored the window");
    }

    #[test]
    fn a_request_is_the_answer_before_the_platform_responds() {
        let mut state = RequestedState::new(false);

        state.observe(false);
        state.settle();
        state.request(true);

        assert!(state.get());

        // The window manager has not applied it yet, so it still reports the old state.
        state.observe(false);

        assert!(state.get(), "an unchanged report does not undo the request");
    }

    #[test]
    fn a_constructor_request_survives_the_first_report() {
        let mut state = RequestedState::new(true);

        state.observe(true);
        state.settle();

        assert!(state.get(), "the window was asked to open maximized");
    }

    #[test]
    fn a_settle_before_the_first_report_keeps_that_report_as_the_baseline() {
        let mut state = RequestedState::new(false);

        state.settle();
        state.observe(true);

        assert!(!state.get(), "the first report is still the state the window opened in");

        state.observe(false);

        assert!(!state.get());
    }
}
