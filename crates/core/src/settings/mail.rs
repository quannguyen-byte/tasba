//! Trình thêm hòm thư. Giữ bản nhập khi kiểm tra thất bại, bỏ khi rời trang.
use super::{Ask, Effect, Settings};
use crate::config::MailConfig;
use crate::data::Secret;
use crate::t;
use crate::widget::mail::{self, ParseBox};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Gmail,
    Outlook,
    ICloud,
    Yahoo,
    Other,
}

impl Provider {
    pub fn name(self) -> &'static str {
        match self {
            Self::Gmail => "Gmail",
            Self::Outlook => "Outlook / Hotmail",
            Self::ICloud => "iCloud",
            Self::Yahoo => "Yahoo",
            Self::Other => t!("Khác", "Other"),
        }
    }

    pub fn server(self) -> Option<&'static str> {
        match self {
            Self::Gmail => Some("imap.gmail.com"),
            Self::ICloud => Some("imap.mail.me.com"),
            Self::Yahoo => Some("imap.mail.yahoo.com"),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Step {
    #[default]
    List,
    Choose,
    Web(Provider),
    Form(Provider),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Wizard {
    pub step: Step,
    pub email: String,
    pub password: Secret,
    pub host: Option<String>,
    pub original: Option<String>,
    pub pending: Option<u64>,
    pub error: Option<&'static str>,
    pub reveal_list: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Do {
    Accounts,
    Add,
    Choose(Provider),
    Retry(String),
    Remove(String),
    Fallback,
    Email(String),
    Password(Secret),
    Host(String),
    Submit,
    Done(u64, Result<(), Failure>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Host,
    Message(&'static str),
}

impl From<&'static str> for Failure {
    fn from(message: &'static str) -> Self {
        Self::Message(message)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Job {
    Web(Provider, Option<String>),
    Imap { email: String, password: Secret, host: Option<String> },
    Remove(String),
}

impl Settings {
    pub(super) fn cancel_mail(&mut self, fx: &mut Vec<Effect>) {
        if let Some(id) = self.mail.pending.take() {
            fx.push(Effect::Settings(Ask::CancelMail(id)));
        }
    }

    pub(super) fn mail_back(&mut self, config: &MailConfig, fx: &mut Vec<Effect>) {
        if self.mail.pending.is_some() {
            self.cancel_mail(fx);
            return;
        }
        self.back = true;
        let m = &mut self.mail;
        if m.step == Step::Form(Provider::Other) && m.host.is_some() && m.original.is_none() {
            m.host = None;
            m.error = None;
        } else if m.step == Step::Form(Provider::Gmail)
            && config.google().is_some()
            && m.original.as_deref().is_none_or(|e| e.ends_with(mail::GOOGLE))
        {
            m.step = Step::Web(Provider::Gmail);
            m.password = Secret::default();
            m.error = None;
        } else {
            let step = if m.step == Step::Choose || m.original.is_some() { Step::List } else { Step::Choose };
            *m = Wizard { step, reveal_list: step == Step::List, ..Wizard::default() };
        }
        self.turn = self.turn.wrapping_add(1);
    }

    pub(super) fn mail_do(&mut self, config: &MailConfig, what: Do, fx: &mut Vec<Effect>) {
        let m = &mut self.mail;
        if let Do::Done(id, result) = what {
            if m.pending != Some(id) {
                return;
            }
            m.pending = None;
            match result {
                Ok(()) => {
                    self.back = m.step != Step::List;
                    *m = Wizard { reveal_list: true, ..Wizard::default() };
                }
                Err(Failure::Host) => {
                    m.host = Some(String::new());
                    m.error = Some(t!(
                        "Chưa tìm được máy chủ. Hãy nhập tên máy chủ thư.",
                        "Enter your mail server name to continue."
                    ));
                }
                Err(Failure::Message(msg)) => m.error = Some(msg),
            }
            self.turn = self.turn.wrapping_add(1);
            return;
        }
        if m.pending.is_some() {
            return;
        }
        m.error = None;
        m.reveal_list = false;
        let job = match what {
            Do::Accounts => {
                *m = Wizard { reveal_list: true, ..Wizard::default() };
                None
            }
            Do::Add => {
                self.editing = None;
                self.text.clear();
                self.find.clear();
                *m = Wizard { step: Step::Choose, ..Wizard::default() };
                None
            }
            Do::Choose(p) => {
                m.step = if p == Provider::Outlook || (p == Provider::Gmail && config.google().is_some()) {
                    Step::Web(p)
                } else {
                    Step::Form(p)
                };
                None
            }
            Do::Retry(entry) => {
                self.editing = None;
                self.text.clear();
                let mut wizard = Wizard { email: mail::email_of_entry(&entry), ..Wizard::default() };
                wizard.step = match mail::parse_box(&entry) {
                    ParseBox::Ok(spec) => match spec.host.as_str() {
                        mail::MICROSOFT => Step::Web(Provider::Outlook),
                        mail::GOOGLE if config.google().is_some() => Step::Web(Provider::Gmail),
                        mail::GOOGLE | "imap.gmail.com" => Step::Form(Provider::Gmail),
                        "imap.mail.me.com" => Step::Form(Provider::ICloud),
                        "imap.mail.yahoo.com" => Step::Form(Provider::Yahoo),
                        _ => {
                            wizard.host = Some(spec.host);
                            Step::Form(Provider::Other)
                        }
                    },
                    ParseBox::Unsupported { .. } => Step::Web(Provider::Outlook),
                    _ => Step::Form(Provider::Other),
                };
                wizard.original = Some(entry);
                *m = wizard;
                None
            }
            Do::Fallback => {
                m.step = Step::Form(Provider::Gmail);
                None
            }
            Do::Email(value) => {
                m.email = value;
                return;
            }
            Do::Host(value) => {
                m.host = Some(value);
                return;
            }
            Do::Password(value) => {
                m.password = value;
                return;
            }
            Do::Remove(entry) => Some(Job::Remove(entry)),
            Do::Submit => match m.step {
                Step::Web(Provider::Gmail) if config.google().is_none() => {
                    m.step = Step::Form(Provider::Gmail);
                    None
                }
                Step::Web(Provider::Outlook) if config.microsoft().is_none() => None,
                Step::Web(p) => Some(Job::Web(p, m.original.as_deref().map(mail::email_of_entry))),
                Step::Form(p) => {
                    let email = m.email.trim();
                    if !mail::is_valid_email(email)
                        || m.original.as_deref().is_some_and(|e| !email.eq_ignore_ascii_case(&mail::email_of_entry(e)))
                    {
                        m.error = Some(t!("Kiểm tra lại địa chỉ email.", "Check the email address."));
                        return;
                    }
                    let host =
                        p.server().map(String::from).or_else(|| m.host.as_deref().map(|h| h.trim().to_lowercase()));
                    if host.as_deref().is_some_and(|h| mail::imap_endpoint(h).is_none()) {
                        m.error = Some(t!("Kiểm tra lại tên máy chủ.", "Check the server name."));
                        return;
                    }
                    let mut password = m.password.clone();
                    if p != Provider::Other
                        || (host.is_none()
                            && matches!(mail::parse_box(email), ParseBox::Ok(spec) if matches!(spec.provider.as_str(), "Gmail" | "Yahoo" | "iCloud")))
                    {
                        password.0.retain(|c| !c.is_whitespace());
                    }
                    if password.0.is_empty() {
                        m.error = Some(t!("Hãy nhập mật khẩu.", "Enter a password."));
                        return;
                    }
                    Some(Job::Imap { email: email.into(), password, host })
                }
                _ => return,
            },
            Do::Done(..) => unreachable!(),
        };
        self.turn = self.turn.wrapping_add(1);
        self.back = false;
        if let Some(job) = job {
            static NEXT: AtomicU64 = AtomicU64::new(1);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            m.pending = Some(id);
            fx.push(Effect::Settings(Ask::Mail(id, job)));
        }
    }
}
