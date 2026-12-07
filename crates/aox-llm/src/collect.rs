use std::sync::Arc;
use std::time::Duration;

use futures_util::{pin_mut, StreamExt};
use tokio_util::sync::CancellationToken;

use aox_types::ErrorCode;

use crate::Collected;
use crate::{Assembler, LlmError, StreamChunk};

pub type ChunkObserver = Arc<dyn Fn(&StreamChunk) + Send + Sync>;

#[derive(Debug, thiserror::Error)]
#[error("{error}")]
pub struct CollectionFailure {
    pub error: LlmError,
    pub collected: Collected,
}

pub async fn collect_stream(
    stream: futures_core::stream::BoxStream<'_, Result<StreamChunk, LlmError>>,
    cancel: &CancellationToken,
) -> Result<Collected, CollectionFailure> {
    collect_stream_with(stream, cancel, None, None).await
}

pub async fn collect_stream_with(
    stream: futures_core::stream::BoxStream<'_, Result<StreamChunk, LlmError>>,
    cancel: &CancellationToken,
    idle_timeout: Option<Duration>,
    on_chunk: Option<&ChunkObserver>,
) -> Result<Collected, CollectionFailure> {
    let mut assembler = Assembler::new();
    let mut chunks = Vec::new();
    let mut saw_finish = false;
    pin_mut!(stream);

    loop {
        let idle = async {
            match idle_timeout {
                Some(duration) if !duration.is_zero() => tokio::time::sleep(duration).await,
                _ => std::future::pending::<()>().await,
            }
        };
        pin_mut!(idle);
        tokio::select! {
            _ = cancel.cancelled() => {
                return Ok(Collected {
                    output: assembler.finish_interrupted(),
                    chunks,
                    saw_finish: false,
                });
            }
            _ = &mut idle => {
                return Err(CollectionFailure {
                    error: LlmError::retryable("model stream was idle")
                        .with_code(ErrorCode::IdleTimeout),
                    collected: Collected {
                        output: assembler.finish(),
                        chunks,
                        saw_finish,
                    },
                });
            }
            item = stream.next() => {
                match item {
                    Some(Ok(chunk)) => {
                        if let Some(on_chunk) = on_chunk {
                            on_chunk(&chunk);
                        }
                        let is_finish = matches!(chunk, StreamChunk::Finish { .. });
                        if let Err(error) = assembler.push(chunk.clone()) {
                            return Err(CollectionFailure {
                                error,
                                collected: Collected {
                                    output: assembler.finish(),
                                    chunks,
                                    saw_finish,
                                },
                            });
                        }
                        chunks.push(chunk);
                        if is_finish {
                            saw_finish = true;
                            break;
                        }
                    }
                    Some(Err(error)) => {
                        return Err(CollectionFailure {
                            error,
                            collected: Collected {
                                output: assembler.finish(),
                                chunks,
                                saw_finish,
                            },
                        });
                    }
                    None => break,
                }
            }
        }
    }

    finalize_collected(assembler, chunks, saw_finish)
}

/// Applies the terminal stream checks shared by every collection path.
#[allow(clippy::result_large_err)] // returned once per stream, not per chunk
pub fn finalize_collected(
    assembler: Assembler,
    chunks: Vec<StreamChunk>,
    saw_finish: bool,
) -> Result<Collected, CollectionFailure> {
    let output = assembler.finish();
    let has_content = output.content.iter().any(|block| match block {
        aox_types::ContentBlock::Text { text } => !text.trim().is_empty(),
        aox_types::ContentBlock::Reasoning { text, signature } => {
            !text.trim().is_empty() || signature.as_ref().is_some_and(|sig| !sig.is_empty())
        }
        _ => true,
    });
    if output.finish == crate::FinishReason::Stop && !has_content {
        return Err(CollectionFailure {
            error: LlmError::retryable("model returned an empty response")
                .with_code(ErrorCode::EmptyResponse),
            collected: Collected {
                output,
                chunks,
                saw_finish,
            },
        });
    }
    if !saw_finish {
        return Err(CollectionFailure {
            error: LlmError::retryable("model stream ended without a finish chunk")
                .with_code(ErrorCode::UnterminatedStream),
            collected: Collected {
                output,
                chunks,
                saw_finish,
            },
        });
    }
    Ok(Collected {
        output,
        chunks,
        saw_finish,
    })
}
