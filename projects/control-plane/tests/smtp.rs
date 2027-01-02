//! Sending through an SMTP server, against a small one of the test that notes what it was told.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use biatec_control_plane::mail::{
    self, Mail, MailConfig, MailError, Mailer, Provider, Sender, Smtp,
};

/// What the server answers where it may refuse. Empty accepts.
#[derive(Clone, Copy, Default)]
struct Replies {
    login: &'static str,
    sender: &'static str,
    receiver: &'static str,
    content: &'static str,
}

#[derive(Default)]
struct Seen {
    connections: AtomicUsize,
    /// The commands, without the lines of messages.
    commands: Mutex<Vec<String>>,
    /// The lines of each message.
    messages: Mutex<Vec<String>>,
}

struct Server {
    port: u16,
    seen: Arc<Seen>,
}

impl Server {
    fn start(replies: Replies) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Seen::default());
        let noted = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                noted.connections.fetch_add(1, Ordering::SeqCst);
                let (noted, stream) = (noted.clone(), stream.unwrap());
                std::thread::spawn(move || {
                    let mut writer = stream.try_clone().unwrap();
                    let mut lines = BufReader::new(stream).lines();
                    let mut say = |text: &str| {
                        let _ = writer.write_all(format!("{text}\r\n").as_bytes());
                    };
                    let or = |reply: &str, ok: &str| match reply {
                        "" => ok.to_owned(),
                        refusal => refusal.to_owned(),
                    };
                    say("220 test");
                    while let Some(Ok(line)) = lines.next() {
                        noted.commands.lock().unwrap().push(line.clone());
                        match line.split([' ', ':']).next().unwrap_or_default() {
                            "EHLO" => say("250-test\r\n250-AUTH PLAIN\r\n250 8BITMIME"),
                            "AUTH" => say(&or(replies.login, "235 2.7.0 welcome")),
                            "MAIL" => say(&or(replies.sender, "250 2.1.0 ok")),
                            "RCPT" => say(&or(replies.receiver, "250 2.1.5 ok")),
                            "DATA" => {
                                say("354 go on");
                                let mut message = Vec::new();
                                while let Some(Ok(line)) = lines.next() {
                                    if line == "." {
                                        break;
                                    }
                                    message.push(line);
                                }
                                noted.messages.lock().unwrap().push(message.join("\n"));
                                say(&or(replies.content, "250 2.0.0 queued"));
                            }
                            "QUIT" => {
                                say("221 bye");
                                break;
                            }
                            _ => say("250 ok"),
                        }
                    }
                });
            }
        });
        Self { port, seen }
    }

    /// With a login, as the providers have it.
    fn url(&self) -> String {
        format!("smtp://mailer:hunter2@127.0.0.1:{}", self.port)
    }

    fn commands(&self) -> Vec<String> {
        self.seen.commands.lock().unwrap().clone()
    }

    fn starting(&self, verb: &str) -> Vec<String> {
        self.commands().into_iter().filter(|line| line.starts_with(verb)).collect()
    }
}

fn sender() -> Sender {
    Sender::new("no-reply@biatec.test", Some("Biatec Feature")).unwrap()
}

fn mail_to(to: &str) -> Mail {
    Mail {
        to: to.into(),
        subject: "An invitation".into(),
        text: "Join us in plain words".into(),
        html: "<p>Join us in <b>HTML</b></p>".into(),
    }
}

/// A server that does not answer must fail the test, not the whole run.
async fn send(mailer: &dyn Mailer, mail: &Mail) -> Result<(), MailError> {
    tokio::time::timeout(Duration::from_secs(30), mailer.send(mail)).await.expect("no answer")
}

#[tokio::test]
async fn a_message_leaves_with_both_of_its_texts() {
    let server = Server::start(Replies::default());
    let config = MailConfig {
        provider: Provider::Smtp { url: server.url() },
        from: "no-reply@biatec.test".into(),
        name: Some("Biatec Feature".into()),
    };
    let mailer = mail::build(Some(config)).unwrap();
    assert!(mailer.enabled());
    send(&*mailer, &mail_to(" eva@example.com ")).await.unwrap();

    // `\0mailer\0hunter2` in base64.
    assert_eq!(server.starting("AUTH"), ["AUTH PLAIN AG1haWxlcgBodW50ZXIy"]);
    assert!(server.starting("MAIL FROM")[0].starts_with("MAIL FROM:<no-reply@biatec.test>"));
    assert_eq!(server.starting("RCPT"), ["RCPT TO:<eva@example.com>"]);
    let messages = server.seen.messages.lock().unwrap().clone();
    let [message] = messages.as_slice() else { panic!("{messages:?}") };
    for header in [
        "From: \"Biatec Feature\" <no-reply@biatec.test>",
        "To: eva@example.com",
        "Subject: An invitation",
        "Content-Type: multipart/alternative;",
        "Content-Type: text/plain; charset=utf-8",
        "Content-Type: text/html; charset=utf-8",
    ] {
        assert!(message.contains(header), "{header}: {message}");
    }
    let plain = message.find("Join us in plain words").expect("the plain text");
    let html = message.find("<p>Join us in <b>HTML</b></p>").expect("the HTML");
    assert!(plain < html, "a reader takes the last one that it can show");
}

#[tokio::test]
async fn a_subject_cannot_add_headers_or_receivers() {
    let server = Server::start(Replies::default());
    let mailer = Smtp::new(&server.url(), sender()).unwrap();
    let mut mail = mail_to("eva@example.com");
    mail.subject = "Hello\r\nBcc: other@example.com".into();
    send(&mailer, &mail).await.unwrap();
    assert_eq!(server.starting("RCPT"), ["RCPT TO:<eva@example.com>"]);
    let message = server.seen.messages.lock().unwrap()[0].clone();
    assert!(!message.lines().any(|line| line.starts_with("Bcc")), "{message}");
    assert!(message.contains("Subject: Hello  Bcc: other@example.com"), "{message}");
}

#[tokio::test]
async fn an_address_that_is_not_plain_reaches_no_server() {
    let server = Server::start(Replies::default());
    let mailer = Smtp::new(&server.url(), sender()).unwrap();
    for to in ["", "eva", "Eva <eva@example.com>", "eva@example.com\r\nRCPT TO:<x@example.com>"] {
        let sent = send(&mailer, &mail_to(to)).await;
        assert!(matches!(sent, Err(MailError::Address)), "{to:?}: {sent:?}");
    }
    assert_eq!(server.seen.connections.load(Ordering::SeqCst), 0);
}

/// A refusal of one receiver says nothing about the provider, every other one does.
#[tokio::test]
async fn refusals_are_told_apart() {
    let receiver = |receiver| Replies { receiver, ..Default::default() };
    let cases = [
        (receiver("550 5.1.1 no such user"), "recipient"),
        (receiver("450 4.2.0 greylisted"), "recipient"),
        (receiver("552 5.2.1 mailbox disabled"), "recipient"),
        (receiver("550 5.7.1 relaying denied"), "refused"),
        (receiver("550 no such user"), "refused"),
        (Replies { sender: "553 5.1.7 bad sender", ..Default::default() }, "refused"),
        (Replies { content: "554 5.6.0 looks like spam", ..Default::default() }, "refused"),
        (Replies { login: "535 5.7.8 bad credentials", ..Default::default() }, "refused"),
        (receiver("451 4.3.0 try again"), "unavailable"),
        (Replies { sender: "421 4.7.0 too fast", ..Default::default() }, "unavailable"),
    ];
    for (replies, expected) in cases {
        let server = Server::start(replies);
        let mailer = Smtp::new(&server.url(), sender()).unwrap();
        let error = send(&mailer, &mail_to("eva@example.com")).await.unwrap_err();
        let (kind, said) = match &error {
            MailError::Recipient(said) => ("recipient", said),
            MailError::Refused(said) => ("refused", said),
            MailError::Unavailable(said) => ("unavailable", said),
            MailError::Address => panic!("{error}"),
        };
        let all = [replies.login, replies.sender, replies.receiver, replies.content].concat();
        assert_eq!(kind, expected, "{all}: {said}");
        // The operator reads why, and no password.
        assert!(said.contains(&all[4..]), "{all}: {said}");
        assert!(!said.contains("hunter2"), "{said}");
    }
}

#[tokio::test]
async fn a_server_that_cannot_be_reached_is_unavailable() {
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let url = format!("smtp://mailer:hunter2@127.0.0.1:{port}");
    let mailer = Smtp::new(&url, sender()).unwrap();
    let error = send(&mailer, &mail_to("eva@example.com")).await.unwrap_err();
    assert!(matches!(error, MailError::Unavailable(_)), "{error:?}");
    assert!(!error.to_string().contains("hunter2"), "{error}");
}

/// `?tls=required` is a promise that nothing leaves unencrypted.
#[tokio::test]
async fn required_encryption_is_not_given_up() {
    let server = Server::start(Replies::default());
    let url = format!("{}?tls=required", server.url());
    let mailer = Smtp::new(&url, sender()).unwrap();
    send(&mailer, &mail_to("eva@example.com")).await.unwrap_err();
    assert!(server.seen.connections.load(Ordering::SeqCst) > 0);
    for verb in ["AUTH", "MAIL", "RCPT", "DATA"] {
        assert_eq!(server.starting(verb), Vec::<String>::new(), "{:?}", server.commands());
    }
}

#[test]
fn wrong_settings_are_refused_without_repeating_the_password() {
    for url in ["http://mailer:hunter2@mail.test", "mailer:hunter2", "smtp://:hunter2@[", ""] {
        let Err(error) = Smtp::new(url, sender()) else { panic!("{url} is taken") };
        assert!(matches!(error, MailError::Unavailable(_)), "{url}: {error:?}");
        assert!(!error.to_string().contains("hunter2"), "{error}");
    }
    // A sender that was not made with `Sender::new`.
    let wrong = Sender { address: "nobody".into(), name: None };
    let made = Smtp::new("smtp://127.0.0.1:25", wrong);
    assert!(matches!(made, Err(MailError::Address)));
}
