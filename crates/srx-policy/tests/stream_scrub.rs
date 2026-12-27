use srx_policy::{ScrubStatus, StreamingSecretScrubber, StreamingTokenRedactor};

fn stream_in_chunks(input: &str, chunk_size: usize) -> (String, u32) {
    let mut redactor = StreamingTokenRedactor::new();
    let mut out = String::new();
    let mut i = 0;
    while i < input.len() {
        let mut end = (i + chunk_size).min(input.len());
        while end < input.len() && !input.is_char_boundary(end) {
            end += 1;
        }
        out.push_str(&redactor.push_str(&input[i..end]));
        i = end;
    }
    out.push_str(&redactor.finish());
    (out, redactor.redaction_count())
}

#[test]
fn streaming_token_redactor_catches_split_api_keys_and_bearer() {
    let cases = [
        ("sk-proj-abc123XYZ789secretTOKEN", "abc123XYZ789secretTOKEN"),
        (
            "ghp_1234567890abcdefghijklmnop",
            "1234567890abcdefghijklmnop",
        ),
        ("AIzaSyFakeKeyPayloadForTest999", "FakeKeyPayloadForTest999"),
        (
            "Bearer my_secret_bearer_token_42",
            "my_secret_bearer_token_42",
        ),
    ];
    for (secret, needle) in cases {
        let line = format!("before {secret} after");
        for size in [1, 2, 3, 5, 7, 13, 64] {
            let (out, count) = stream_in_chunks(&line, size);
            assert_eq!(count, 1, "secret={secret} chunk={size} out={out}");
            assert!(!out.contains(needle), "leaked tail for chunk={size}: {out}");
            assert_eq!(out, "before [REDACTED:SRX] after");
        }
    }
}

#[test]
fn streaming_token_redactor_catches_long_jwt_across_chunks() {
    let jwt = format!(
        "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.{}.{}",
        "A".repeat(260),
        "B".repeat(260)
    );
    assert!(jwt.len() > 500);
    let line = format!("tok={jwt} done");
    for size in [1, 4, 17, 63] {
        let (out, count) = stream_in_chunks(&line, size);
        assert_eq!(count, 1, "chunk={size}");
        assert!(!out.contains(&"A".repeat(20)));
        assert!(!out.contains(&"B".repeat(20)));
        assert_eq!(out, "tok=[REDACTED:SRX] done");
    }
}

#[test]
fn streaming_token_redactor_catches_pem_and_oversized_secret_tails() {
    let pem = format!(
        "header\n-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\nfooter",
        "MIIEvgIBADANBgkqhkiG9w0BAQEFAASCBKgwggSkAgEAAoIBAQ\n".repeat(34)
    );
    assert!(pem.len() > 1600);
    for size in [1, 7, 31, 128] {
        let (out, count) = stream_in_chunks(&pem, size);
        assert_eq!(count, 1, "chunk={size}");
        assert!(!out.contains("MIIEvgIBADAN"));
        assert!(!out.contains("END PRIVATE KEY"));
        assert_eq!(out, "header\n[REDACTED:SRX]\nfooter");
    }

    let huge = format!("sk-proj-{} end", "Z".repeat(9 * 1024));
    let (out, count) = stream_in_chunks(&huge, 64);
    assert_eq!(count, 1);
    assert!(!out.contains("ZZZZ"));
    assert_eq!(out, "[REDACTED:SRX] end");
}

#[test]
fn streaming_secret_scrubber_preserves_split_detection() {
    let mut scrubber = StreamingSecretScrubber::new();
    let s1 = scrubber.push_chunk(b"hello sk");
    assert_eq!(s1, ScrubStatus::Clean);
    let s2 = scrubber.push_chunk(b"-proj-999999999999");
    assert!(matches!(s2, ScrubStatus::SecretFound { match_count } if match_count >= 1));
}
