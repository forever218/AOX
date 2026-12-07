//! Semantic intents. Renderers translate keys, clicks, and native gestures
//! into these; only the controller turns them into core mutations.

use aox_api::{
    CoreError, ModelSelection, Notice, PermissionMode, ProviderError, SecretString, SelectionError,
    SelectionScope, SelectionView,
};
use aox_types::{ApprovalId, ApprovalOutcome, MessageId, QuestionOutcome, ToolCallId};

use crate::composer::SubmitPriority;

#[derive(Clone, Debug)]
pub enum UiIntent {
    Submit {
        message: aox_types::Message,
        priority: SubmitPriority,
    },
    SubmitComposer,
    CancelTurn,
    Approve {
        id: ApprovalId,
        outcome: ApprovalOutcome,
    },
    AnswerQuestion {
        call: ToolCallId,
        outcome: QuestionOutcome,
    },
    SetPermissionMode {
        mode: PermissionMode,
        /// A user-initiated change; bypass requires this to be true.
        acknowledged: bool,
    },
    SelectModel {
        selection: ModelSelection,
        scope: SelectionScope,
    },
    SetCredential {
        provider: String,
        secret: SecretString,
    },
    ClearCredential {
        provider: String,
    },
    TestProvider {
        provider: String,
    },
    ReloadCatalog,
    Compact,
}

#[derive(Clone, Debug, Default)]
pub struct UiOutcome {
    pub message_id: Option<MessageId>,
    pub selection: Option<SelectionView>,
    pub notice: Option<Notice>,
    pub provider_test: Option<aox_api::ProviderTestView>,
}

#[derive(Debug, thiserror::Error)]
pub enum UiError {
    #[error(transparent)]
    Core(#[from] CoreError),
    #[error(transparent)]
    Selection(#[from] SelectionError),
    #[error(transparent)]
    Provider(#[from] ProviderError),
    #[error("no core is attached")]
    NoCore,
    #[error("{0}")]
    Invalid(String),
}

impl UiError {
    #[must_use]
    pub fn notice(&self) -> Notice {
        match self {
            Self::Core(error) => error.notice(),
            Self::Selection(error) => Notice::new(error.code(), error.to_string()),
            Self::Provider(error) => Notice::new(error.code, error.message.clone()),
            Self::NoCore => Notice::plain(aox_types::ErrorCode::CoreUnavailable),
            Self::Invalid(message) => {
                Notice::new(aox_types::ErrorCode::InvalidInput, message.clone())
            }
        }
    }
}
