//! The clipboard channel, for text only.

use ironrdp_cliprdr::backend::CliprdrBackend;
use ironrdp_cliprdr::pdu::{
    ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsRequest, FileContentsResponse,
    FormatDataRequest, FormatDataResponse, LockDataId, OwnedFormatDataResponse,
};
use ironrdp_cliprdr::{Cliprdr, CliprdrClient};
use ironrdp_session::{ActiveStage, SessionError, SessionErrorExt as _, SessionResult};
use tokio::sync::mpsc::UnboundedSender;
use zeroize::Zeroizing;

use crate::{Command, Event};

/// The channel calls [`Backend`] while it handles data. What it says is put in the queue of commands, as an answer
/// needs the channel again.
pub enum Message {
    /// Our text, or `None` when the server has something newer. It is kept until the server asks for it.
    Offer(Option<Zeroizing<String>>),
    /// The channel starts and wants to know what we have.
    Start,
    /// The server has new text.
    Fetch,
    /// The server wants our text.
    Wanted(ClipboardFormatId),
}

#[derive(Debug)]
struct Backend(UnboundedSender<Command>);

pub fn channel(commands: UnboundedSender<Command>) -> CliprdrClient {
    Cliprdr::new(Box::new(Backend(commands)))
}

/// Handles a message and returns what to send to the server. `text` is what we offer.
pub fn handle(
    stage: &mut ActiveStage,
    message: Message,
    text: &mut Option<Zeroizing<String>>,
) -> SessionResult<Vec<u8>> {
    let Some(channel) = stage.get_svc_processor_mut::<CliprdrClient>() else { return Ok(Vec::new()) };
    let ready = channel.is_ready();
    let messages = match message {
        Message::Offer(new) => {
            *text = new;
            if text.is_none() || !ready {
                return Ok(Vec::new()); // `Start` comes later.
            }
            channel.initiate_copy(&formats(text))
        }
        Message::Start => channel.initiate_copy(&formats(text)),
        Message::Fetch if ready => channel.initiate_paste(ClipboardFormatId::CF_UNICODETEXT),
        Message::Wanted(format) if ready => channel.submit_format_data(match text {
            Some(text) if format == ClipboardFormatId::CF_UNICODETEXT => {
                OwnedFormatDataResponse::new_unicode_string(&text.replace("\r\n", "\n").replace('\n', "\r\n"))
            }
            _ => OwnedFormatDataResponse::new_error(),
        }),
        _ => return Ok(Vec::new()),
    };
    stage.process_svc_processor_messages(messages.map_err(SessionError::pdu)?)
}

fn formats(text: &Option<Zeroizing<String>>) -> Vec<ClipboardFormat> {
    text.iter().map(|_| ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT)).collect()
}

impl Backend {
    fn send(&self, message: Message) {
        let _ = self.0.send(Command::Clipboard(message));
    }
}

ironrdp_core::impl_as_any!(Backend);

impl CliprdrBackend for Backend {
    fn temporary_directory(&self) -> &str {
        ""
    }

    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        ClipboardGeneralCapabilityFlags::USE_LONG_FORMAT_NAMES
    }

    fn on_ready(&mut self) {}

    fn on_request_format_list(&mut self) {
        self.send(Message::Start);
    }

    fn on_process_negotiated_capabilities(&mut self, _: ClipboardGeneralCapabilityFlags) {}

    fn on_remote_copy(&mut self, formats: &[ClipboardFormat]) {
        self.send(Message::Offer(None));
        if formats.iter().any(|format| format.id == ClipboardFormatId::CF_UNICODETEXT) {
            self.send(Message::Fetch);
        }
    }

    fn on_format_data_request(&mut self, request: FormatDataRequest) {
        self.send(Message::Wanted(request.format));
    }

    fn on_format_data_response(&mut self, response: FormatDataResponse<'_>) {
        if !response.is_error()
            && let Ok(text) = response.to_unicode_string()
        {
            let _ = self.0.send(Command::Event(Event::Clipboard(text.replace("\r\n", "\n"))));
        }
    }

    // Files are not offered, so nobody should ask for them.
    fn on_file_contents_request(&mut self, _: FileContentsRequest) {}
    fn on_file_contents_response(&mut self, _: FileContentsResponse<'_>) {}
    fn on_lock(&mut self, _: LockDataId) {}
    fn on_unlock(&mut self, _: LockDataId) {}
}
