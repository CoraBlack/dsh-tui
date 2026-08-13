//! Renderable views over the fold state.
//!
//! Each view is a pure function of (state, frame area) drawing into the
//! Ratatui buffer; views hold no protocol or process logic. The conversation
//! view lands in M1-4, the input area in M1-5, and the status bar in M1-6.
