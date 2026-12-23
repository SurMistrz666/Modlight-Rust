//! Not upstream: the audit log for the administration page (the SPA's
//! `src/admin/actions.ts`), see [`crate::data::audit_log`].

use serde_json::{Value, json};
use uuid::Uuid;

use crate::data::audit_log::{AUDIT_WORDS, AuditQuery, AuditWord, page_of_audit_log};
use crate::rpc::{ActionCtx, ActionResult, RpcRegistry};

pub fn register(reg: &mut RpcRegistry) {
    reg.register("admin", "loadAuditLog", load_audit_log);
}

/// `{ text, actions }` of each word; anything else in the list is no word.
fn words(list: Option<&Value>) -> Vec<AuditWord> {
    let list = list.and_then(Value::as_array).into_iter().flatten();
    let word = |entry: &Value| {
        let text = entry.get("text")?.as_str().filter(|text| !text.is_empty())?.to_string();
        let actions = entry.get("actions").and_then(Value::as_array).into_iter().flatten();
        Some(AuditWord { text, actions: actions.filter_map(Value::as_str).map(str::to_string).collect() })
    };
    list.filter_map(word).take(AUDIT_WORDS).collect()
}

/// `loadAuditLog({ before?, kind?, search? }): Promise<AuditPage>`
async fn load_audit_log(ctx: ActionCtx) -> ActionResult {
    ctx.require_admin().await?;
    let field = |key: &str| ctx.args.raw(0).and_then(|query| query.get(key));
    let before = match field("before").and_then(Value::as_str) {
        Some(id) => match Uuid::parse_str(id) {
            Ok(id) => Some(id),
            // Not an entry: nothing is older than it.
            Err(_) => return Ok(json!({ "entries": [], "more": false })),
        },
        None => None,
    };
    let kind = field("kind").and_then(Value::as_str).map(str::to_string);
    let query = AuditQuery { before, kind, search: words(field("search")) };
    Ok(serde_json::to_value(page_of_audit_log(&ctx.state.db, &query).await?)?)
}
