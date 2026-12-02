use nimbra_core::listing::Header;
use nimbra_core::mail::{Client, Person};
use nimbra_core::mailstore::MailStore;
use nimbra_core::rich::Block;
use serde_json::{Value, json};

use super::protocol::{Command, ReadMail, Reply, SearchMail};

const PAGE_SIZE: usize = 5;
const BODY_LIMIT: usize = 12_288;

pub(crate) fn read(db: &MailStore, client: &Client, command: Command) -> Reply {
    match command {
        Command::SearchMail(search) => search_mail(db, search),
        Command::ReadMail(read) => read_mail(db, client, read),
        _ => Reply::error("Unsupported mail read"),
    }
}

fn search_mail(db: &MailStore, search: SearchMail) -> Reply {
    let query = search.query.trim();
    if query.is_empty()
        || query.len() > 512
        || query.chars().any(char::is_control)
        || !(1..=30).contains(&search.limit)
    {
        return Reply::error(
            "Provide a search query of up to 512 bytes and a limit between 1 and 30.",
        );
    }
    let Ok(rows) = db.search(query, search.limit + 1) else {
        return Reply::error("Nimbra could not search this account.");
    };
    let has_more = rows.len() > search.limit;
    let threads: Vec<_> = rows
        .into_iter()
        .take(search.limit)
        .filter_map(|row| {
            let id = row.id.filter(|id| valid_thread_id(id))?;
            Some(json!({
                "thread_id": id,
                "subject": prefix(&row.subject, 512),
                "sender": prefix(&row.sender, 256),
                "sender_address": prefix(&row.sender_address, 256),
                "snippet": prefix(&row.snippet, 512),
                "timestamp_ms": row.timestamp_ms
            }))
        })
        .collect();
    Reply::Ok(json!({"threads": threads, "has_more": has_more}))
}

fn read_mail(db: &MailStore, client: &Client, read: ReadMail) -> Reply {
    if !valid_thread_id(&read.thread_id) {
        return Reply::error("Use a thread ID returned by search_mail.");
    }
    let Ok(Some(row)) = db.thread(&read.thread_id) else {
        return Reply::error("That thread is unavailable in this account's mail index.");
    };
    let next = read.offset.saturating_add(PAGE_SIZE);
    let (messages, total): (Vec<_>, _) = if row.loaded {
        let total = row.earlier.len() + 1;
        let messages = row
            .earlier
            .iter()
            .rev()
            .map(|message| (&message.header, message.blocks.as_slice()))
            .chain(std::iter::once((&row.header, row.body.as_slice())))
            .skip(read.offset)
            .take(PAGE_SIZE)
            .map(|(header, blocks)| message_json(header, blocks))
            .collect();
        (messages, total)
    } else {
        // Only a thread already identified in the approved account's index can be fetched.
        let Ok(all) = client.thread(&read.thread_id) else {
            return Reply::error("Nimbra could not fetch this thread from the mail provider.");
        };
        let total = all.len();
        let messages = all
            .iter()
            .skip(read.offset)
            .take(PAGE_SIZE)
            .map(|message| message_json(&Header::from_message(message), &message.blocks))
            .collect();
        (messages, total)
    };
    Reply::Ok(json!({
        "thread_id": read.thread_id, "subject": prefix(&row.subject, 512),
        "messages": messages, "next_offset": (next < total).then_some(next)
    }))
}

fn valid_thread_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 1024 && !id.chars().any(char::is_control)
}

fn message_json(header: &Header, blocks: &[Block]) -> Value {
    let mut body = String::new();
    let mut truncated = false;
    for block in blocks {
        if body.len() == BODY_LIMIT {
            truncated = true;
            break;
        }
        if !body.is_empty() {
            body.push('\n');
        }
        let part = prefix(&block.text, BODY_LIMIT - body.len());
        body.push_str(part);
        if part.len() < block.text.len() {
            truncated = true;
            break;
        }
    }
    let attachments: Vec<_> = header
        .attachments
        .iter()
        .take(10)
        .map(|attachment| json!({"name": prefix(&attachment.name, 256), "size": attachment.size}))
        .collect();
    json!({
        "from": person(&header.from),
        "to": people(&header.to),
        "cc": people(&header.cc),
        "bcc": people(&header.bcc),
        "timestamp_ms": header.date_ms,
        "body": body,
        "body_truncated": truncated,
        "attachments": attachments
    })
}

fn prefix(text: &str, bytes: usize) -> &str {
    &text[..text.floor_char_boundary(bytes)]
}

fn person(person: &Person) -> Value {
    json!({"name": prefix(&person.name, 100), "address": prefix(&person.address, 254)})
}

fn people(people: &[Person]) -> Vec<Value> {
    people.iter().take(10).map(person).collect()
}
