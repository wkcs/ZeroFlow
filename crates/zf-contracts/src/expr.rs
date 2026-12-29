//! 非图灵完备、纯只读的轻量化工作流条件表达式求值器（用于 `when` 与 `transitions`）。

use serde_json::Value;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ExprError {
    #[error("表达式语法错误: {0}")]
    Syntax(String),
    #[error("未闭合括号或引号")]
    UnclosedDelimiter,
    #[error("不支持的运算符或函数: {0}")]
    Unsupported(String),
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Ident(String),
    Str(String),
    Num(f64),
    Bool(bool),
    Null,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    Not,
    In,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Comma,
}

pub fn validate_expr(expr: &str) -> Result<(), ExprError> {
    let tokens = tokenize(expr)?;
    if tokens.is_empty() {
        return Err(ExprError::Syntax("表达式不能为空".into()));
    }
    let mut parser = Parser {
        tokens: &tokens,
        pos: 0,
    };
    let _ast = parser.parse_or()?;
    if parser.pos != tokens.len() {
        return Err(ExprError::Syntax("存在多余的后缀符号".into()));
    }
    Ok(())
}

pub fn eval_bool(expr: &str, ctx: &Value) -> Result<bool, ExprError> {
    let tokens = tokenize(expr)?;
    let mut parser = Parser {
        tokens: &tokens,
        pos: 0,
    };
    let ast = parser.parse_or()?;
    if parser.pos != tokens.len() {
        return Err(ExprError::Syntax("存在多余的后缀符号".into()));
    }
    Ok(truthy(&eval_node(&ast, ctx)?))
}

#[derive(Debug, Clone)]
enum Ast {
    Literal(Value),
    List(Vec<Ast>),
    Path(String),
    Exists(String),
    Len(String),
    Not(Box<Ast>),
    Binary(BinOp, Box<Ast>, Box<Ast>),
}

#[derive(Debug, Clone, Copy)]
enum BinOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    In,
}

fn tokenize(input: &str) -> Result<Vec<Token>, ExprError> {
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < bytes.len() {
        let ch = bytes[i] as char;
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        if input[i..].starts_with("==") {
            out.push(Token::Eq);
            i += 2;
            continue;
        }
        if input[i..].starts_with("!=") {
            out.push(Token::Ne);
            i += 2;
            continue;
        }
        if input[i..].starts_with("<=") {
            out.push(Token::Le);
            i += 2;
            continue;
        }
        if input[i..].starts_with(">=") {
            out.push(Token::Ge);
            i += 2;
            continue;
        }
        if input[i..].starts_with("&&") {
            out.push(Token::And);
            i += 2;
            continue;
        }
        if input[i..].starts_with("||") {
            out.push(Token::Or);
            i += 2;
            continue;
        }
        match ch {
            '<' => {
                out.push(Token::Lt);
                i += 1;
            }
            '>' => {
                out.push(Token::Gt);
                i += 1;
            }
            '!' => {
                out.push(Token::Not);
                i += 1;
            }
            '(' => {
                out.push(Token::LParen);
                i += 1;
            }
            ')' => {
                out.push(Token::RParen);
                i += 1;
            }
            '[' => {
                out.push(Token::LBracket);
                i += 1;
            }
            ']' => {
                out.push(Token::RBracket);
                i += 1;
            }
            ',' => {
                out.push(Token::Comma);
                i += 1;
            }
            '"' | '\'' => {
                let quote = ch;
                i += 1;
                let start = i;
                while i < bytes.len() && bytes[i] as char != quote {
                    i += 1;
                }
                if i >= bytes.len() {
                    return Err(ExprError::UnclosedDelimiter);
                }
                out.push(Token::Str(input[start..i].to_string()));
                i += 1;
            }
            _ if ch.is_ascii_digit() || (ch == '-' && i + 1 < bytes.len() && (bytes[i + 1] as char).is_ascii_digit()) => {
                let start = i;
                i += 1;
                while i < bytes.len() && ((bytes[i] as char).is_ascii_digit() || bytes[i] == b'.') {
                    i += 1;
                }
                let n: f64 = input[start..i]
                    .parse()
                    .map_err(|_| ExprError::Syntax("数字格式非法".into()))?;
                out.push(Token::Num(n));
            }
            _ if ch.is_ascii_alphabetic() || ch == '_' => {
                let start = i;
                while i < bytes.len() {
                    let c = bytes[i] as char;
                    if c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-' {
                        i += 1;
                    } else {
                        break;
                    }
                }
                let word = &input[start..i];
                match word {
                    "true" => out.push(Token::Bool(true)),
                    "false" => out.push(Token::Bool(false)),
                    "null" => out.push(Token::Null),
                    "in" => out.push(Token::In),
                    _ => out.push(Token::Ident(word.to_string())),
                }
            }
            _ => return Err(ExprError::Unsupported(format!("未知字符 `{ch}`"))),
        }
    }
    Ok(out)
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<&Token> {
        let tok = self.tokens.get(self.pos);
        if tok.is_some() {
            self.pos += 1;
        }
        tok
    }

    fn parse_or(&mut self) -> Result<Ast, ExprError> {
        let mut left = self.parse_and()?;
        while matches!(self.peek(), Some(Token::Or)) {
            self.next();
            let right = self.parse_and()?;
            left = Ast::Binary(BinOp::Or, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Ast, ExprError> {
        let mut left = self.parse_cmp()?;
        while matches!(self.peek(), Some(Token::And)) {
            self.next();
            let right = self.parse_cmp()?;
            left = Ast::Binary(BinOp::And, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_cmp(&mut self) -> Result<Ast, ExprError> {
        let left = self.parse_unary()?;
        let op = match self.peek() {
            Some(Token::Eq) => Some(BinOp::Eq),
            Some(Token::Ne) => Some(BinOp::Ne),
            Some(Token::Lt) => Some(BinOp::Lt),
            Some(Token::Le) => Some(BinOp::Le),
            Some(Token::Gt) => Some(BinOp::Gt),
            Some(Token::Ge) => Some(BinOp::Ge),
            Some(Token::In) => Some(BinOp::In),
            _ => None,
        };
        if let Some(op) = op {
            self.next();
            let right = self.parse_unary()?;
            Ok(Ast::Binary(op, Box::new(left), Box::new(right)))
        } else {
            Ok(left)
        }
    }

    fn parse_unary(&mut self) -> Result<Ast, ExprError> {
        if matches!(self.peek(), Some(Token::Not)) {
            self.next();
            return Ok(Ast::Not(Box::new(self.parse_unary()?)));
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<Ast, ExprError> {
        match self.next().cloned() {
            Some(Token::Bool(b)) => Ok(Ast::Literal(Value::Bool(b))),
            Some(Token::Null) => Ok(Ast::Literal(Value::Null)),
            Some(Token::Str(s)) => Ok(Ast::Literal(Value::String(s))),
            Some(Token::Num(n)) => {
                let num = serde_json::Number::from_f64(n)
                    .ok_or_else(|| ExprError::Syntax("非法浮点数".into()))?;
                Ok(Ast::Literal(Value::Number(num)))
            }
            Some(Token::Ident(name)) => {
                if name == "exists" && matches!(self.peek(), Some(Token::LParen)) {
                    self.next();
                    let arg = match self.next().cloned() {
                        Some(Token::Ident(path)) | Some(Token::Str(path)) => path,
                        _ => return Err(ExprError::Syntax("exists(...) 参数必须为路径".into())),
                    };
                    if !matches!(self.next(), Some(Token::RParen)) {
                        return Err(ExprError::UnclosedDelimiter);
                    }
                    Ok(Ast::Exists(arg))
                } else if name == "len" && matches!(self.peek(), Some(Token::LParen)) {
                    self.next();
                    let arg = match self.next().cloned() {
                        Some(Token::Ident(path)) | Some(Token::Str(path)) => path,
                        _ => return Err(ExprError::Syntax("len(...) 参数必须为路径".into())),
                    };
                    if !matches!(self.next(), Some(Token::RParen)) {
                        return Err(ExprError::UnclosedDelimiter);
                    }
                    Ok(Ast::Len(arg))
                } else if matches!(self.peek(), Some(Token::LParen)) {
                    Err(ExprError::Unsupported(format!("不允许调用函数 `{name}`")))
                } else {
                    Ok(Ast::Path(name))
                }
            }
            Some(Token::LParen) => {
                let inner = self.parse_or()?;
                if !matches!(self.next(), Some(Token::RParen)) {
                    return Err(ExprError::UnclosedDelimiter);
                }
                Ok(inner)
            }
            Some(Token::LBracket) => {
                let mut items = Vec::new();
                while !matches!(self.peek(), Some(Token::RBracket) | None) {
                    items.push(self.parse_or()?);
                    if matches!(self.peek(), Some(Token::Comma)) {
                        self.next();
                    } else {
                        break;
                    }
                }
                if !matches!(self.next(), Some(Token::RBracket)) {
                    return Err(ExprError::UnclosedDelimiter);
                }
                Ok(Ast::List(items))
            }
            other => Err(ExprError::Syntax(format!("意外的 token: {other:?}"))),
        }
    }
}

fn resolve_path<'a>(ctx: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = ctx;
    for seg in path.split('.') {
        cur = cur.get(seg)?;
    }
    Some(cur)
}

fn eval_node(ast: &Ast, ctx: &Value) -> Result<Value, ExprError> {
    match ast {
        Ast::Literal(v) => Ok(v.clone()),
        Ast::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(eval_node(item, ctx)?);
            }
            Ok(Value::Array(out))
        }
        Ast::Path(path) => Ok(resolve_path(ctx, path).cloned().unwrap_or(Value::Null)),
        Ast::Exists(path) => Ok(Value::Bool(
            resolve_path(ctx, path).is_some_and(|v| !v.is_null()),
        )),
        Ast::Len(path) => {
            let count = match resolve_path(ctx, path) {
                Some(Value::Array(arr)) => arr.len(),
                Some(Value::Object(map)) => map.len(),
                Some(Value::String(s)) => s.chars().count(),
                None | Some(Value::Null) => 0,
                Some(_) => {
                    return Err(ExprError::Syntax(format!(
                        "len({path}) 仅支持数组、对象或字符串"
                    )));
                }
            };
            Ok(Value::Number(serde_json::Number::from(count as u64)))
        }
        Ast::Not(inner) => Ok(Value::Bool(!truthy(&eval_node(inner, ctx)?))),
        Ast::Binary(op, l, r) => match op {
            BinOp::And => Ok(Value::Bool(
                truthy(&eval_node(l, ctx)?) && truthy(&eval_node(r, ctx)?),
            )),
            BinOp::Or => Ok(Value::Bool(
                truthy(&eval_node(l, ctx)?) || truthy(&eval_node(r, ctx)?),
            )),
            BinOp::Eq => Ok(Value::Bool(json_values_equal(
                &eval_node(l, ctx)?,
                &eval_node(r, ctx)?,
            ))),
            BinOp::Ne => Ok(Value::Bool(!json_values_equal(
                &eval_node(l, ctx)?,
                &eval_node(r, ctx)?,
            ))),
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let lv = eval_node(l, ctx)?;
                let rv = eval_node(r, ctx)?;
                let ord = match (lv.as_f64(), rv.as_f64()) {
                    (Some(a), Some(b)) => a.partial_cmp(&b),
                    _ => match (lv.as_str(), rv.as_str()) {
                        (Some(a), Some(b)) => Some(a.cmp(b)),
                        _ => None,
                    },
                };
                let matched = match (ord, op) {
                    (Some(o), BinOp::Lt) => o.is_lt(),
                    (Some(o), BinOp::Le) => o.is_le(),
                    (Some(o), BinOp::Gt) => o.is_gt(),
                    (Some(o), BinOp::Ge) => o.is_ge(),
                    _ => false,
                };
                Ok(Value::Bool(matched))
            }
            BinOp::In => {
                let lv = eval_node(l, ctx)?;
                let rv = eval_node(r, ctx)?;
                let found = rv.as_array().is_some_and(|arr| arr.contains(&lv));
                Ok(Value::Bool(found))
            }
        },
    }
}

fn json_values_equal(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn expr_evaluation_works() {
        let ctx = json!({
            "inputs": { "mode": "full", "enable_test": true },
            "rework_count": 2,
            "artifacts": { "test": { "meta": { "passed": false } } }
        });
        assert!(eval_bool("inputs.enable_test == true && rework_count < 3", &ctx).unwrap());
        assert!(eval_bool("inputs.mode in ['quick', 'full']", &ctx).unwrap());
        assert!(eval_bool(
            "exists(artifacts.test.meta.passed) && !artifacts.test.meta.passed",
            &ctx
        )
        .unwrap());
        assert!(!eval_bool("rework_count >= 3", &ctx).unwrap());
    }

    #[test]
    fn expr_rejects_arbitrary_calls() {
        assert!(validate_expr("exec('rm -rf')").is_err());
    }

    #[test]
    fn expr_len_supports_collections_and_consistency_assertions() {
        let ctx = json!({
            "coverage_selfcheck": {
                "sources_total": 28,
                "sources_recorded_inaccessible": 1
            },
            "sources": [1, 2, 3],
            "meta": { "a": 1, "b": 2 },
            "label": "中文ok",
            "inaccessible_sources": [1]
        });
        assert!(eval_bool("len(sources) == 3", &ctx).unwrap());
        assert!(eval_bool("len(meta) == 2", &ctx).unwrap());
        assert!(eval_bool("len(label) == 4", &ctx).unwrap());
        assert!(eval_bool("len(missing.field) == 0", &ctx).unwrap());
        assert!(!eval_bool("coverage_selfcheck.sources_total == len(sources)", &ctx).unwrap());
        assert!(!eval_bool(
            "!exists(coverage_selfcheck.sources_total) || coverage_selfcheck.sources_total == len(sources)",
            &ctx
        )
        .unwrap());
        assert!(eval_bool(
            "!exists(coverage_selfcheck.sources_recorded_inaccessible) || coverage_selfcheck.sources_recorded_inaccessible == len(inaccessible_sources)",
            &ctx
        )
        .unwrap());
        assert!(eval_bool(
            "!exists(other.total) || other.total == len(sources)",
            &ctx
        )
        .unwrap());
        assert!(eval_bool("len(coverage_selfcheck.sources_total)", &ctx).is_err());
        assert!(validate_expr("len(sources").is_err());
        assert!(validate_expr("len(123)").is_err());
    }
}
