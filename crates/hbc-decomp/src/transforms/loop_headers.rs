// Put the code of a loop header back into the loop.
//
// Structure recovery writes `head: r = a[i]; if (r === 2) goto out; ..` as
// `r = a[i]; while (r !== 2) { .. }`, which the iterator patterns match. The
// inliner makes that right when `r` is used only in the condition
// (`while (a[i] !== 2)`). Otherwise the read would run once instead of on every
// iteration, and the loop has to be `while (true) { r = a[i]; if (r === 2) break; .. }`.

use crate::analysis::LOOP_HEADER_MARK;
use crate::ir::{
    map_nested_bodies_mut, AssignTarget, Binding, Constant, Expression, Statement, UnaryOp, Value,
    Visitor,
};
use std::collections::BTreeMap;

pub fn settle_loop_headers(stmts: Vec<Statement>) -> Vec<Statement> {
    let mut counts = Counts::default();
    for stmt in &stmts {
        counts.visit_statement(stmt);
    }
    if !counts.marked {
        return stmts;
    }
    settle(stmts, &counts)
}

#[derive(Default)]
struct Counts {
    uses: BTreeMap<u32, usize>,
    defs: BTreeMap<u32, usize>,
    marked: bool,
}

impl<'a> Visitor<'a> for Counts {
    fn visit_statement(&mut self, stmt: &'a Statement) {
        self.marked |= is_mark(stmt);
        self.walk_statement(stmt);
    }
    fn visit_expression(&mut self, expr: &'a Expression) {
        if let Expression::Value(Value::Binding(Binding::Register(r))) = expr {
            *self.uses.entry(*r).or_default() += 1;
        }
        self.walk_expression(expr);
    }
    fn visit_assign_target(&mut self, target: &'a AssignTarget) {
        if let AssignTarget::Binding(Binding::Register(r)) = target {
            *self.defs.entry(*r).or_default() += 1;
        }
        self.walk_assign_target(target);
    }
}

fn is_mark(stmt: &Statement) -> bool {
    matches!(stmt, Statement::Comment(c) if c == LOOP_HEADER_MARK)
}

fn settle(stmts: Vec<Statement>, counts: &Counts) -> Vec<Statement> {
    let mut result: Vec<Statement> = Vec::with_capacity(stmts.len());
    // Where the header of the loop that comes next starts in `result`.
    let mut header_at: Option<usize> = None;
    for mut stmt in stmts {
        if is_mark(&stmt) {
            header_at = Some(result.len());
            continue;
        }
        map_nested_bodies_mut(&mut stmt, |body| settle(body, counts));
        if !matches!(stmt, Statement::While { .. } | Statement::For { .. }) {
            result.push(stmt);
            continue;
        }
        let Some(at) = header_at.take() else {
            result.push(stmt);
            continue;
        };
        let (condition, update) = match &stmt {
            Statement::While { condition, .. } => (Some(condition), None),
            Statement::For {
                condition, update, ..
            } => (condition.as_ref(), update.as_deref()),
            _ => (None, None),
        };
        let Some(condition) = condition.cloned() else {
            result.push(stmt);
            continue;
        };
        let (labels, header): (Vec<Statement>, Vec<Statement>) = result
            .split_off(at)
            .into_iter()
            .partition(|s| matches!(s, Statement::Comment(_)));
        if can_stay_outside(&header, &condition, counts) {
            result.extend(header);
            result.extend(labels);
            result.push(stmt);
            continue;
        }
        let update = update.cloned();
        let (Statement::While { body, .. } | Statement::For { body, .. }) = stmt else {
            continue;
        };
        let mut inside = header;
        inside.push(Statement::If {
            condition: Expression::unary(UnaryOp::Not, condition),
            then_body: vec![Statement::Break(None)],
            else_body: vec![],
        });
        inside.extend(body);
        inside.extend(update);
        result.extend(labels);
        result.push(Statement::While {
            condition: Expression::constant(Constant::Bool(true)),
            body: inside,
        });
    }
    result
}

// Whether the inliner will fold all of `header` into the condition, or what is
// left of it is the same on every iteration.
fn can_stay_outside(header: &[Statement], condition: &Expression, counts: &Counts) -> bool {
    let count = |m: &BTreeMap<u32, usize>, r: u32| m.get(&r).copied().unwrap_or(0);
    let mut varying: Vec<(u32, &Expression)> = Vec::new();
    for stmt in header {
        let Statement::Assign {
            target: AssignTarget::Binding(Binding::Register(r)),
            value,
        } = stmt
        else {
            return false;
        };
        if count(&counts.defs, *r) != 1 {
            return false;
        }
        if matches!(
            value,
            Expression::Value(
                Value::Constant(_) | Value::Global | Value::Parameter(_) | Value::This
            )
        ) {
            continue;
        }
        if count(&counts.uses, *r) != 1 {
            return false;
        }
        varying.push((*r, value));
    }
    // Every value goes into the next one and the last into the condition. That
    // is more than two reads side by side need, but with a call among them
    // their order matters.
    let uses = |expr: &Expression, r: u32| crate::ir::expr_uses_register(expr, r);
    let chained = varying.iter().enumerate().all(|(i, (r, _))| {
        varying
            .get(i + 1)
            .map_or_else(|| uses(condition, *r), |(_, next)| uses(next, *r))
    });
    let effects = varying.iter().any(|(_, v)| v.has_side_effects());
    chained
        || (!effects
            && varying.iter().enumerate().all(|(i, (r, _))| {
                uses(condition, *r) || varying[i + 1..].iter().any(|(_, v)| uses(v, *r))
            }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(r: u32) -> Statement {
        Statement::assign_reg(
            r,
            Expression::index(Expression::register(8), Expression::register(9)),
        )
    }

    fn program(body: Vec<Statement>) -> Vec<Statement> {
        vec![
            Statement::Comment(LOOP_HEADER_MARK.to_string()),
            item(1),
            Statement::While {
                condition: Expression::register(1),
                body,
            },
        ]
    }

    #[test]
    fn a_value_the_body_reads_is_fetched_on_every_iteration() {
        let out = settle_loop_headers(program(vec![Statement::Expr(Expression::call(
            Expression::register(7),
            vec![Expression::register(1)],
        ))]));
        assert_eq!(out.len(), 1);
        let Statement::While { condition, body } = &out[0] else {
            panic!("{}", out[0]);
        };
        assert_eq!(condition, &Expression::constant(Constant::Bool(true)));
        assert_eq!(body[0], item(1));
        assert!(matches!(&body[1], Statement::If { then_body, .. }
            if then_body == &vec![Statement::Break(None)]));
    }

    #[test]
    fn a_value_only_the_condition_reads_is_left_to_the_inliner() {
        let out = settle_loop_headers(program(vec![]));
        assert_eq!(out.len(), 2);
        assert_eq!(out[0], item(1));
    }
}
