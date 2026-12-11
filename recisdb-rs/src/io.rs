use std::cell::RefCell;
use std::future::Future;
use std::io;
use std::io::Write;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{ready, Context, Poll};

use futures_util::io::{AllowStdIo, BufReader};
use futures_util::task::AtomicWaker;
use futures_util::{AsyncBufRead, AsyncWrite};
use log::{error, info, warn};
use pin_project_lite::pin_project;

use b25_sys::{DecoderOptions as B25DecoderOptions, StreamDecoder as B25StreamDecoder};
#[cfg(feature = "b61")]
use b61_sys::{DecoderOptions as B61DecoderOptions, StreamDecoder as B61StreamDecoder};

pub(crate) enum DecoderConfig {
    B25(B25DecoderOptions),
    #[cfg(feature = "b61")]
    B61(B61DecoderOptions),
}

enum DecoderBackend {
    #[cfg(test)]
    Mock(recovery_tests::MockDecoder),
    B25(B25StreamDecoder),
    #[cfg(feature = "b61")]
    B61(B61StreamDecoder),
}

impl std::io::Read for DecoderBackend {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            #[cfg(test)]
            Self::Mock(decoder) => std::io::Read::read(decoder, buf),
            Self::B25(decoder) => std::io::Read::read(decoder, buf),
            #[cfg(feature = "b61")]
            Self::B61(decoder) => std::io::Read::read(decoder, buf),
        }
    }
}

impl std::io::Write for DecoderBackend {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            #[cfg(test)]
            Self::Mock(decoder) => std::io::Write::write(decoder, buf),
            Self::B25(decoder) => std::io::Write::write(decoder, buf),
            #[cfg(feature = "b61")]
            Self::B61(decoder) => std::io::Write::write(decoder, buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            #[cfg(test)]
            Self::Mock(_) => Ok(()),
            Self::B25(decoder) => std::io::Write::flush(decoder),
            #[cfg(feature = "b61")]
            Self::B61(decoder) => std::io::Write::flush(decoder),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum StreamCompletion {
    Finished(u64),
    Interrupted(u64),
}

pin_project! {
    pub(crate) struct AsyncInOutTriple {
        #[pin]
        i: Box<dyn AsyncBufRead + Unpin + 'static>,
        o: AllowStdIo<Box<dyn Write>>,
        dec: RefCell<Option<BufReader<AllowStdIo<DecoderBackend>>>>,
        amt: u64,
        recovery: DecoderRecovery,
        abort: Arc<AtomicBool>,
        abort_waker: Arc<AtomicWaker>,
        input_eof: bool,
        progress_tx: std::sync::mpsc::Sender<u64>,
    }
}

impl AsyncInOutTriple {
    const CAP: usize = 1600000;
    pub fn new(
        i: Box<dyn AsyncBufRead + Unpin>,
        o: Box<dyn Write>,
        config: Option<DecoderConfig>,
        continue_on_error: bool,
    ) -> (Self, std::sync::mpsc::Receiver<u64>) {
        let raw = config.and_then(|op| match DecoderBackend::new(op) {
            Ok(raw) => Some(raw),
            Err(e) => {
                error!("Error occurred while initializing the decoder. ({})", e);
                if !continue_on_error {
                    std::process::exit(-1)
                }
                warn!("Continuing with the original stream; encrypted packets remain encrypted.");
                None
            }
        });

        let dec = {
            let buffered_decoder = raw
                .map(AllowStdIo::new)
                .map(|raw| BufReader::with_capacity(Self::CAP, raw));

            RefCell::new(buffered_decoder)
        };

        let o = AllowStdIo::new(o);

        let abort: Arc<AtomicBool> = Default::default();
        let weak = Arc::downgrade(&abort);
        let abort_waker = Arc::new(AtomicWaker::new());
        let signal_waker = Arc::downgrade(&abort_waker);
        ctrlc::set_handler(move || {
            if let Some(ptr) = weak.upgrade() {
                ptr.store(true, Ordering::Relaxed);
            }
            if let Some(waker) = signal_waker.upgrade() {
                waker.wake();
            }
        })
        .expect("Error setting Ctrl-C handler");

        let (progress_tx, progress_rx) = std::sync::mpsc::channel();
        (
            Self {
                i,
                o,
                dec,
                amt: 0,
                abort,
                abort_waker,
                input_eof: false,
                progress_tx,
                recovery: DecoderRecovery {
                    enabled: continue_on_error,
                },
            },
            progress_rx,
        )
    }
}

impl DecoderBackend {
    fn new(config: DecoderConfig) -> io::Result<Self> {
        match config {
            DecoderConfig::B25(options) => {
                let mut decoder = B25StreamDecoder::new(options)?;
                #[cfg(unix)]
                crate::mail::enable_b25(&mut decoder)?;
                Ok(Self::B25(decoder))
            }
            #[cfg(feature = "b61")]
            DecoderConfig::B61(options) => {
                let mut decoder = B61StreamDecoder::new(options)?;
                #[cfg(unix)]
                crate::mail::enable_b61(&mut decoder)?;
                Ok(Self::B61(decoder))
            }
        }
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;
    use futures_util::AsyncRead;
    use std::io::{Read, Write};
    use std::sync::Mutex;

    pub(super) struct MockDecoder {
        pub pending: Vec<u8>,
        failures: usize,
    }
    impl Write for MockDecoder {
        fn write(&mut self, input: &[u8]) -> io::Result<usize> {
            if self.failures > 0 {
                self.failures -= 1;
                return Err(io::Error::new(
                    io::ErrorKind::Other,
                    "injected decoder failure",
                ));
            }
            self.pending
                .extend(input.iter().map(|b| b.to_ascii_uppercase()));
            Ok(input.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl Read for MockDecoder {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            let n = out.len().min(self.pending.len());
            out[..n].copy_from_slice(&self.pending[..n]);
            self.pending.drain(..n);
            Ok(n)
        }
    }
    struct Output(Arc<Mutex<Vec<u8>>>);
    impl Write for Output {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    struct PendingInput;
    impl AsyncRead for PendingInput {
        fn poll_read(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            _buf: &mut [u8],
        ) -> Poll<io::Result<usize>> {
            Poll::Pending
        }
    }
    impl AsyncBufRead for PendingInput {
        fn poll_fill_buf(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<&[u8]>> {
            Poll::Pending
        }
        fn consume(self: Pin<&mut Self>, _amt: usize) {}
    }
    fn run(failures: usize, enabled: bool, raw: bool) -> (io::Result<StreamCompletion>, Vec<u8>) {
        let output = Arc::new(Mutex::new(Vec::new()));
        let (progress_tx, _rx) = std::sync::mpsc::channel();
        let body = AsyncInOutTriple {
            i: Box::new(BufReader::with_capacity(
                1,
                futures_util::io::Cursor::new(b"abcde".to_vec()),
            )),
            o: AllowStdIo::new(Box::new(Output(output.clone()))),
            dec: RefCell::new(if raw {
                None
            } else {
                Some(BufReader::new(AllowStdIo::new(DecoderBackend::Mock(
                    MockDecoder {
                        pending: Vec::new(),
                        failures,
                    },
                ))))
            }),
            amt: 0,
            recovery: DecoderRecovery {
                enabled,
            },
            abort: Arc::new(AtomicBool::new(false)),
            abort_waker: Arc::new(AtomicWaker::new()),
            input_eof: false,
            progress_tx,
        };
        let result = futures_executor::block_on(body);
        let bytes = output.lock().unwrap().clone();
        (result, bytes)
    }
    #[test]
    fn transient_failure_continues_with_raw_output() {
        let (result, output) = run(1, true, false);
        assert_eq!(result.unwrap(), StreamCompletion::Finished(5));
        assert_eq!(output, b"abcde");
    }
    #[test]
    fn persistent_failure_continues_with_raw_output() {
        let (result, output) = run(4, true, false);
        assert_eq!(result.unwrap(), StreamCompletion::Finished(5));
        assert_eq!(output, b"abcde");
    }
    #[test]
    fn strict_failure_exits_immediately() {
        let (result, output) = run(1, false, false);
        assert!(result.is_err());
        assert!(output.is_empty());
    }
    #[test]
    fn explicit_raw_passthrough_is_unchanged() {
        let (result, output) = run(0, true, true);
        assert_eq!(result.unwrap(), StreamCompletion::Finished(5));
        assert_eq!(output, b"abcde");
    }
    #[test]
    fn raw_abort_wakes_a_pending_input_read() {
        let output = Arc::new(Mutex::new(Vec::new()));
        let (progress_tx, _rx) = std::sync::mpsc::channel();
        let abort = Arc::new(AtomicBool::new(false));
        let abort_waker = Arc::new(AtomicWaker::new());
        let body = AsyncInOutTriple {
            i: Box::new(BufReader::new(PendingInput)),
            o: AllowStdIo::new(Box::new(Output(output))),
            dec: RefCell::new(None),
            amt: 0,
            recovery: DecoderRecovery {
                enabled: false,
            },
            abort: Arc::clone(&abort),
            abort_waker: Arc::clone(&abort_waker),
            input_eof: false,
            progress_tx,
        };
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(10));
            abort.store(true, Ordering::Relaxed);
            abort_waker.wake();
        });
        assert_eq!(futures_executor::block_on(body).unwrap(), StreamCompletion::Interrupted(0));
    }
}

struct DecoderRecovery {
    enabled: bool,
}

impl DecoderRecovery {
    fn recover(&mut self, error: io::Error) -> io::Result<()> {
        if !self.enabled {
            return Err(error);
        }
        warn!("Decoder failed ({error}); continuing with the original stream. Buffered packets may be lost and encrypted packets remain encrypted.");
        Ok(())
    }
}

impl Future for AsyncInOutTriple {
    type Output = io::Result<StreamCompletion>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut this = self.project();

        this.abort_waker.register(cx.waker());
        let _ = this.progress_tx.send(*this.amt);

        match this.dec.get_mut() {
            Some(ref mut dec) => {
                //    A.         B.
                // In -> Decoder -> Out
                if !*this.input_eof && !this.abort.load(Ordering::Relaxed) {
                    // A(source)
                    let buffer = ready!(this.i.as_mut().poll_fill_buf(cx))?;
                    if buffer.is_empty() {
                        // go to finalization
                        *this.input_eof = true;
                        cx.waker().wake_by_ref();
                        return Poll::Pending;
                    } else {
                        // A(sink)
                        match ready!(Pin::new(&mut *dec).poll_write(cx, buffer)) {
                            Ok(0) => return Poll::Ready(Err(io::ErrorKind::WriteZero.into())),
                            Ok(i) => {
                                *this.amt += i as u64;
                                this.i.as_mut().consume(i);
                            }
                            Err(e) => {
                                this.recovery.recover(e)?;
                                *this.dec.get_mut() = None;
                                cx.waker().wake_by_ref();
                                return Poll::Pending;
                            }
                        }
                    }

                    // B(source)
                    let buffer = match ready!(Pin::new(&mut *dec).poll_fill_buf(cx)) {
                        Ok(buffer) => buffer,
                        Err(e) => {
                            this.recovery.recover(e)?;
                            *this.dec.get_mut() = None;
                            cx.waker().wake_by_ref();
                            return Poll::Pending;
                        }
                    };
                    if !buffer.is_empty() {
                        // B(sink)
                        let j = ready!(Pin::new(&mut this.o).poll_write(cx, buffer))?;
                        if j == 0 {
                            return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
                        }
                        Pin::new(&mut *dec).consume(j);
                    }

                    cx.waker().wake_by_ref();
                    return Poll::Pending;
                }

                // Finalize
                info!("Flushing the buffer…");

                // A(sink)
                ready!(Pin::new(&mut *dec).poll_flush(cx))?;
                // B(source)
                loop {
                    match Pin::new(&mut *dec).poll_fill_buf(cx) {
                        Poll::Ready(Ok(buffer)) if buffer.is_empty() => {
                            ready!(Pin::new(&mut this.o).poll_flush(cx))?;
                            return Poll::Ready(Ok(if this.abort.load(Ordering::Relaxed) {
                                StreamCompletion::Interrupted(*this.amt)
                            } else {
                                StreamCompletion::Finished(*this.amt)
                            }));
                        }
                        Poll::Ready(Ok(buffer)) => {
                            // B(sink)
                            let j = ready!(Pin::new(&mut this.o).poll_write(cx, buffer))?;
                            if j == 0 {
                                return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
                            }
                            Pin::new(&mut *dec).consume(j);
                        }
                        Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                        Poll::Pending => continue,
                    }
                }
            }
            _ => {
                // pass through
                if this.abort.load(Ordering::Relaxed) {
                    ready!(Pin::new(&mut this.o).poll_flush(cx))?;
                    return Poll::Ready(Ok(StreamCompletion::Interrupted(*this.amt)));
                }
                let buffer = ready!(this.i.as_mut().poll_fill_buf(cx))?;
                if buffer.is_empty() {
                    ready!(Pin::new(&mut this.o).poll_flush(cx))?;
                    return Poll::Ready(Ok(if this.abort.load(Ordering::Relaxed) {
                        StreamCompletion::Interrupted(*this.amt)
                    } else {
                        StreamCompletion::Finished(*this.amt)
                    }));
                }

                let i = ready!(Pin::new(&mut this.o).poll_write(cx, buffer))?;
                if i == 0 {
                    return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
                }
                *this.amt += i as u64;
                this.i.as_mut().consume(i);

                cx.waker().wake_by_ref();
                Poll::Pending
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_executor::block_on;
    use std::io::Cursor;

    fn pass_through(input: &[u8], interrupted: bool) -> AsyncInOutTriple {
        let (progress_tx, _) = std::sync::mpsc::channel();
        AsyncInOutTriple {
            i: Box::new(BufReader::new(AllowStdIo::new(Cursor::new(input.to_vec())))),
            o: AllowStdIo::new(Box::new(Vec::<u8>::new()) as Box<dyn Write>),
            dec: RefCell::new(None),
            amt: 0,
            recovery: DecoderRecovery { enabled: false },
            abort: Arc::new(AtomicBool::new(interrupted)),
            abort_waker: Arc::new(AtomicWaker::new()),
            input_eof: false,
            progress_tx,
        }
    }

    #[test]
    fn pass_through_eof_is_finished() {
        let stream = pass_through(&[1, 2, 3, 4], false);
        assert_eq!(block_on(stream).unwrap(), StreamCompletion::Finished(4));
    }

    #[test]
    fn pass_through_signal_is_interrupted() {
        let stream = pass_through(&[1, 2, 3, 4], true);
        assert_eq!(block_on(stream).unwrap(), StreamCompletion::Interrupted(0));
    }

    #[test]
    fn pass_through_signal_preserves_processed_bytes() {
        let mut stream = pass_through(&[], false);
        stream.i = Box::new(BufReader::with_capacity(
            3,
            AllowStdIo::new(Cursor::new(vec![1, 2, 3, 4, 5])),
        ));
        let mut cx = Context::from_waker(futures_util::task::noop_waker_ref());
        assert!(Pin::new(&mut stream).poll(&mut cx).is_pending());
        assert_eq!(stream.amt, 3);

        stream.abort.store(true, Ordering::Relaxed);
        assert_eq!(block_on(stream).unwrap(), StreamCompletion::Interrupted(3));
    }

    #[test]
    fn pass_through_flush_error_is_propagated() {
        struct FlushError;

        impl Write for FlushError {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                Ok(buf.len())
            }

            fn flush(&mut self) -> io::Result<()> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
        }

        let mut stream = pass_through(&[1, 2, 3, 4], false);
        stream.o = AllowStdIo::new(Box::new(FlushError) as Box<dyn Write>);
        assert_eq!(
            block_on(stream).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    }
}
