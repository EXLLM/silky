use std::thread;
use std::time::{Duration, Instant};
use bytes::Bytes;
use stream_pipe::{
    net::{ApiKey, NetTarget, Transport},
    spsc::byte_spsc_channel_for_thread,
    transport::{h1::H1, h2::H2, h3::H3},
    ui::ChatBuffer,
};

const URL: &str = "https://api.inceptionlabs.ai/v1";
const PAYLOAD: &[u8] = br#"{"model":"mercury-3","messages":[{"role":"user","content":"Write a 60-word concise paragraph about artificial intelligence."}],"stream":true,"max_tokens":500}"#;

fn run_test<T: Transport + 'static>(name: &'static str, transport: T) {
    let t0 = Instant::now();
    let target = NetTarget::from_url(URL).unwrap();
    let key = ApiKey::new(&std::env::var("SILKY_CLOUD_API_KEY").expect("set SILKY_CLOUD_API_KEY for the cloud benchmark")).unwrap();
    let (mut prod, cons) = byte_spsc_channel_for_thread(thread::current());
    let mut ui = ChatBuffer::new();
    ui.attach(cons);

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    let h = thread::spawn(move || {
        rt.block_on(async move {
            let res = transport.stream_chat_body(&target, &key, Bytes::from_static(PAYLOAD), &mut prod).await;
            if let Err(e) = res {
                eprintln!("{name} stream_chat_body err: {e}");
            }
        });
    });

    let mut first_time = None;
    while !ui.is_done() {
        if t0.elapsed() > Duration::from_secs(30) {
            eprintln!("{name} 超时");
            break;
        }
        if ui.arm_wake_if_idle() {
            thread::park_timeout(Duration::from_millis(10));
            ui.disarm_wake();
        }
        ui.on_vsync_tick();
        if first_time.is_none() && !ui.text().is_empty() {
            first_time = Some(t0.elapsed());
        }
    }
    let _ = h.join();
    let elapsed = t0.elapsed();
    println!("RESULT_{name}: ttft_ms={:.2} total_ms={:.2} chars={} text_preview={:?}",
        first_time.unwrap_or(elapsed).as_secs_f64() * 1000.0,
        elapsed.as_secs_f64() * 1000.0,
        ui.text().len(),
        ui.text().chars().take(40).collect::<String>()
    );
}

#[test]
#[ignore = "makes a real API request; set SILKY_CLOUD_API_KEY and run explicitly"]
fn test_cloud_h1() {
    run_test("H1", H1);
}

#[test]
#[ignore = "makes a real API request; set SILKY_CLOUD_API_KEY and run explicitly"]
fn test_cloud_h2() {
    run_test("H2", H2);
}

#[test]
#[ignore = "makes a real API request; set SILKY_CLOUD_API_KEY and run explicitly"]
fn test_cloud_h3() {
    run_test("H3", H3);
}
