//! Bounded model workers. Only the caller handles IME state and learning.
use linuxime_core::{
    Candidate, LearningMemory, NeuralReranker, ScoreQuery, ZenzClient, sanitize_neural_output,
};
use std::sync::mpsc::{self, SyncSender};
use std::time::{Duration, Instant};

type Candidates = Vec<(String, f64)>;
type Job = Box<dyn FnOnce(&ZenzClient) + Send>;

#[derive(Clone)]
pub struct Worker(SyncSender<Job>);

impl Worker {
    pub fn new(client: ZenzClient) -> Self {
        let (send, recv) = mpsc::sync_channel::<Job>(1);
        std::thread::spawn(move || {
            for job in recv {
                job(&client);
            }
        });
        Self(send)
    }

    fn run<T: Send + 'static>(
        &self,
        deadline: Instant,
        work: impl FnOnce(&ZenzClient) -> Option<T> + Send + 'static,
    ) -> Option<T> {
        if Instant::now() >= deadline {
            return None;
        }
        let (send, recv) = mpsc::channel();
        self.0
            .try_send(Box::new(move |client| {
                if Instant::now() < deadline {
                    let _ = send.send(work(client));
                }
            }))
            .ok()?;
        recv.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .ok()?
    }

    pub fn prepare(&self, reading: String, left: String, live: bool) -> Prepared {
        let r = reading.clone();
        let l = left.clone();
        let result = if live {
            Reply::Draft(
                self.run(Instant::now() + Duration::from_millis(45), move |c| {
                    c.generate(&r, &l).ok()
                }),
            )
        } else {
            Reply::Final(
                self.run(Instant::now() + Duration::from_millis(1500), move |c| {
                    c.generate_nbest(&r, &l).ok()
                }),
            )
        };
        Prepared {
            reading,
            left,
            result,
        }
    }
}

enum Reply {
    Draft(Option<String>),
    Final(Option<Candidates>),
}

pub struct Prepared {
    pub reading: String,
    pub left: String,
    result: Reply,
}

pub struct BackendReranker {
    pub accurate: Worker,
    pub fast: Worker,
    pub prepared: Option<Prepared>,
    pub deadline: Instant,
}

impl BackendReranker {
    pub fn new(main: ZenzClient, fast: Option<ZenzClient>) -> Self {
        let accurate = Worker::new(main);
        Self {
            fast: fast.map(Worker::new).unwrap_or_else(|| accurate.clone()),
            accurate,
            prepared: None,
            deadline: Instant::now(),
        }
    }
}

impl NeuralReranker for BackendReranker {
    // A timeout must fall straight back to the dictionary without a second HTTP request.
    fn rerank(&self, _: &str, _: &str, _: &str, _: &LearningMemory, _: &mut [Candidate]) {}

    fn generate_neural_candidates(
        &self,
        reading: &str,
        left: &str,
        _: &str,
        _: &LearningMemory,
    ) -> Option<Candidates> {
        if let Some(p) = &self.prepared {
            if p.reading == reading && p.left == left {
                if let Reply::Final(result) = &p.result {
                    return result.clone();
                }
            }
        }
        let r = reading.to_owned();
        let l = left.to_owned();
        self.accurate
            .run(self.deadline, move |c| c.generate_nbest(&r, &l).ok())
    }

    fn score_outputs(&self, queries: &[ScoreQuery]) -> Option<Vec<f64>> {
        let queries = queries.to_vec();
        self.accurate
            .run(self.deadline, move |c| c.score_batch(&queries))
    }

    fn live_draft(&self, reading: &str, left: &str, memory: &LearningMemory) -> Option<String> {
        if let Some(ev) = memory
            .recent_corrections(16)
            .into_iter()
            .find(|ev| ev.reading == reading)
        {
            return Some(ev.accepted.clone());
        }
        let r = reading.to_owned();
        let l = left.to_owned();
        let raw = match &self.prepared {
            Some(Prepared {
                reading: pr,
                left: pl,
                result: Reply::Draft(result),
            }) if pr == reading && pl == left => result.clone()?,
            _ => self
                .fast
                .run(self.deadline, move |c| c.generate(&r, &l).ok())?,
        };
        let clean = sanitize_neural_output(reading, &raw);
        memory
            .apply_word_corrections(reading, &clean)
            .or(Some(clean))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_model_falls_back_to_dictionary_for_draft_and_conversion() {
        let mut backend = BackendReranker::new(ZenzClient::new(Default::default()), None);
        let (release, blocked) = mpsc::channel::<()>();
        backend
            .accurate
            .0
            .send(Box::new(move |_| {
                let _ = blocked.recv();
            }))
            .unwrap();
        backend.deadline = Instant::now() + Duration::from_millis(20);
        let dict = linuxime_core::Dictionary::from_tsv_str("にほんご\t日本語\tnoun\t2000\n");
        let conv = linuxime_core::Converter::new(dict, backend);
        let memory = LearningMemory::default();
        assert_eq!(
            conv.live_draft("にほんご", "", &memory).as_deref(),
            Some("日本語")
        );
        assert_eq!(
            conv.convert("にほんご", "", "", &memory, 5)[0].surface,
            "日本語"
        );
        drop(release);
    }

    #[test]
    fn timed_out_reply_cannot_reach_next_request() {
        let worker = Worker::new(ZenzClient::new(Default::default()));
        let (release, blocked) = mpsc::channel::<()>();
        let first = worker.run(Instant::now() + Duration::from_millis(15), move |_| {
            let _ = blocked.recv();
            Some(1)
        });
        assert_eq!(first, None);
        let _ = release.send(());
        assert_eq!(
            worker.run(Instant::now() + Duration::from_secs(1), |_| Some(2)),
            Some(2)
        );
    }
}
