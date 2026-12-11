//! Server-Sent Events: parser incremental do formato `text/event-stream`.

use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub struct SseEvent {
    pub id: Option<String>,
    /// Tipo do evento; "message" quando o servidor não informa.
    pub event: String,
    pub data: String,
    /// Quando chegou, contado do envio da request.
    pub at: Duration,
}

/// Recebe pedaços do corpo e devolve os eventos completos.
#[derive(Default)]
pub struct SseParser {
    buf: String,
    id: Option<String>,
    event: Option<String>,
    data: Vec<String>,
}

impl SseParser {
    pub fn push(&mut self, chunk: &str, at: Duration) -> Vec<SseEvent> {
        self.buf.push_str(chunk);
        let mut out = Vec::new();
        while let Some(pos) = self.buf.find('\n') {
            let mut line: String = self.buf.drain(..=pos).collect();
            line.pop();
            if line.ends_with('\r') {
                line.pop();
            }
            if line.is_empty() {
                if let Some(ev) = self.dispatch(at) {
                    out.push(ev);
                }
                continue;
            }
            if line.starts_with(':') {
                continue; // comentário / keep-alive
            }
            let (field, value) = match line.split_once(':') {
                Some((f, v)) => (f.to_string(), v.strip_prefix(' ').unwrap_or(v).to_string()),
                None => (line.clone(), String::new()),
            };
            match field.as_str() {
                "data" => self.data.push(value),
                "event" => self.event = Some(value),
                "id" => self.id = Some(value),
                _ => {} // retry e campos desconhecidos
            }
        }
        out
    }

    /// Fim do corpo: entrega um evento que ficou sem a linha em branco final.
    pub fn finish(&mut self, at: Duration) -> Option<SseEvent> {
        if !self.buf.is_empty() {
            let rest = std::mem::take(&mut self.buf);
            let mut evs = self.push(&(rest + "\n"), at);
            if let Some(e) = evs.pop() {
                return Some(e);
            }
        }
        self.dispatch(at)
    }

    fn dispatch(&mut self, at: Duration) -> Option<SseEvent> {
        if self.data.is_empty() && self.event.is_none() {
            return None;
        }
        let ev = SseEvent {
            id: self.id.clone(),
            event: self.event.take().unwrap_or_else(|| "message".into()),
            data: std::mem::take(&mut self.data).join("\n"),
            at,
        };
        Some(ev)
    }
}

/// Eventos de um corpo inteiro (respostas do histórico).
pub fn parse_sse(body: &str) -> Vec<SseEvent> {
    let mut p = SseParser::default();
    let mut out = p.push(body, Duration::ZERO);
    out.extend(p.finish(Duration::ZERO));
    out
}

pub fn is_event_stream(content_type: Option<&str>) -> bool {
    content_type.is_some_and(|c| {
        c.trim_start()
            .to_ascii_lowercase()
            .starts_with("text/event-stream")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_across_chunks() {
        let mut p = SseParser::default();
        let t = Duration::from_millis(5);
        assert!(p.push(": ping\nevent: preco\nid: 7\nda", t).is_empty());
        let evs = p.push("ta: {\"v\":1}\ndata: linha2\r\n\r\ndata: oi\n\n", t);
        assert_eq!(evs.len(), 2);
        assert_eq!(evs[0].event, "preco");
        assert_eq!(evs[0].id.as_deref(), Some("7"));
        assert_eq!(evs[0].data, "{\"v\":1}\nlinha2");
        assert_eq!(evs[1].event, "message");
        assert_eq!(evs[1].id.as_deref(), Some("7"), "id continua valendo");
        assert!(p.push("data: sem fim", t).is_empty());
        assert_eq!(p.finish(t).unwrap().data, "sem fim");
    }

    #[test]
    fn whole_body() {
        let evs = parse_sse("data: a\n\nevent: x\ndata: b\n\n");
        assert_eq!(evs.len(), 2);
        assert!(is_event_stream(Some("text/event-stream; charset=utf-8")));
        assert!(!is_event_stream(Some("application/json")));
    }
}
