//! SIP signalling and RTP media for the dial-up modem gateway.
//!
//! RetroWeb's virtual modem is reached in two ways:
//!
//! * over a serial port, with a real modem on the other end (the classic
//!   setup), and
//! * over SIP, with an analog line terminal such as a Linksys PAP2T-NA
//!   converting the analog line to SIP.
//!
//! The modules here implement the SIP side only. The modem itself lives in
//! `crate::modem_dsp`, and the glue that binds a SIP call to RetroWeb's
//! existing PPP, proxy and BBS services lives in `crate::modem_sip`.
//!
//! The SIP transaction state ([`server::SipCallState`]) and the modem line
//! state ([`crate::modem_dsp::ModemLineState`]) are deliberately kept apart,
//! so that "the SIP call is up", "the modem is still negotiating", "the modem
//! is in data mode", "the modem asked for a retrain" and "the call was hung
//! up" stay distinguishable.

pub mod client;
pub mod digest;
pub mod md5;
pub mod media;
pub mod message;
pub mod rtp;
pub mod sdp;
pub mod server;
pub mod transport;
pub mod uri;
pub use client::{SipClient, SipClientConfig};
pub use message::{reason_phrase};

pub use server::{SipServer, SipServerConfig};
pub use uri::SipUri;
