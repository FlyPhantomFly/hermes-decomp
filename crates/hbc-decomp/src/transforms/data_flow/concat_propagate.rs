use crate::ir::{
    AssignTarget, BinaryOp, Binding, Constant, Expression, MutVisitor, Statement, Value,
};
use std::collections::BTreeMap;

// Propagates string concatenations across multiple assignments to reconstruct
// complete template literals.
//
// Example:
// ```javascript
// let r1 = "User ";
// let r2 = r1 + name;
// let r3 = r2 + " signed in.";
// console.log(r3);
// ```
// Becomes:
// ```javascript
// ...
// console.log(`User ${name} signed in.`);
// ```
pub fn propagate_concatenation(mut stmts: Vec<Statement>) -> Vec<Statement> {
    let mut visitor = ConcatPropagator::new();
    visitor.use_counts = count_register_uses(&stmts);
    visitor.visit_statement_list(&mut stmts);
    stmts
}

struct ConcatPropagator {
    // Maps a register to its current known TemplateLiteral state
    tracked_strings: BTreeMap<u32, Expression>,
    // Reads of each register over the whole body. A template with embedded
    // expressions is written into a use only when that is the register's single
    // read; copying it into several uses evaluates its parts once per copy
    // (`{ [prefix + "A"]: f }` came out with the key built three times).
    use_counts: BTreeMap<u32, usize>,
}

fn count_register_uses(stmts: &[Statement]) -> BTreeMap<u32, usize> {
    struct C(BTreeMap<u32, usize>);
    impl<'a> crate::ir::Visitor<'a> for C {
        fn visit_expression(&mut self, expr: &'a Expression) {
            if let Expression::Value(Value::Binding(Binding::Register(r))) = expr {
                *self.0.entry(*r).or_insert(0) += 1;
            }
            self.walk_expression(expr);
        }
    }
    let mut c = C(BTreeMap::new());
    for s in stmts {
        crate::ir::Visitor::visit_statement(&mut c, s);
    }
    c.0
}

fn assigned_registers(stmt: &Statement) -> Vec<u32> {
    struct C(Vec<u32>);
    impl<'a> crate::ir::Visitor<'a> for C {
        fn visit_assign_target(&mut self, target: &'a AssignTarget) {
            if let AssignTarget::Binding(Binding::Register(r)) = target {
                self.0.push(*r);
            }
            self.walk_assign_target(target);
        }
    }
    let mut c = C(Vec::new());
    crate::ir::Visitor::visit_statement(&mut c, stmt);
    c.0
}

impl ConcatPropagator {
    // `r` is assigned: neither its own string nor one built from it holds.
    fn forget(&mut self, r: u32) {
        self.tracked_strings
            .retain(|&k, v| k != r && !crate::ir::expr_uses_register(v, r));
    }

    fn new() -> Self {
        Self {
            tracked_strings: BTreeMap::new(),
            use_counts: BTreeMap::new(),
        }
    }

    fn build_template_literal(s: &str) -> Expression {
        Expression::TemplateLiteral {
            quasis: vec![s.to_string()],
            expressions: vec![],
        }
    }

    fn append_to_template(base: &Expression, addition: &Expression) -> Option<Expression> {
        if let Expression::TemplateLiteral {
            quasis,
            expressions,
        } = base
        {
            let mut new_quasis = quasis.clone();
            let mut new_exprs = expressions.clone();

            match addition {
                Expression::Value(Value::Constant(Constant::String(s))) => {
                    // Append to the last quasi
                    if let Some(last) = new_quasis.last_mut() {
                        last.push_str(s);
                    } else {
                        new_quasis.push(s.clone());
                    }
                }
                _ => {
                    // Add as a new expression
                    new_exprs.push(addition.clone());
                    new_quasis.push(String::new()); // Followed by an empty quasi
                }
            }

            Some(Expression::TemplateLiteral {
                quasis: new_quasis,
                expressions: new_exprs,
            })
        } else {
            None
        }
    }

    fn get_register(expr: &Expression) -> Option<u32> {
        if let Expression::Value(Value::Binding(Binding::Register(r))) = expr {
            Some(*r)
        } else {
            None
        }
    }

    fn is_string_or_template(expr: &Expression) -> bool {
        matches!(
            expr,
            Expression::TemplateLiteral { .. }
                | Expression::Value(Value::Constant(Constant::String(_)))
        )
    }

    fn expr_to_template_base(expr: &Expression) -> Expression {
        match expr {
            Expression::TemplateLiteral { .. } => expr.clone(),
            Expression::Value(Value::Constant(Constant::String(s))) => {
                Self::build_template_literal(s)
            }
            _ => Expression::TemplateLiteral {
                quasis: vec![String::new(), String::new()],
                expressions: vec![expr.clone()],
            },
        }
    }
}

impl MutVisitor for ConcatPropagator {
    fn visit_statement_list(&mut self, stmts: &mut Vec<Statement>) {
        // We process top-down linearly to follow data flow
        for stmt in stmts.iter_mut() {
            self.visit_statement(stmt);
        }
    }

    fn visit_statement(&mut self, stmt: &mut Statement) {
        match stmt {
            Statement::Assign {
                target: AssignTarget::Binding(Binding::Register(r)),
                value,
            } => {
                // First, try replacing variables inside the value using walk_expression
                self.walk_expression(value);

                self.forget(*r);

                // Now analyze if this assignment creates or extends a tracked string
                match &*value {
                    Expression::Value(Value::Constant(Constant::String(s))) => {
                        // Starts a string chain
                        self.tracked_strings
                            .insert(*r, Self::build_template_literal(s));
                    }
                    Expression::Binary {
                        op: BinaryOp::Add,
                        left,
                        right,
                    } => {
                        // Check if either side guarantees this is a string concatenation
                        if Self::is_string_or_template(left) || Self::is_string_or_template(right) {
                            let base = Self::expr_to_template_base(left);
                            if let Some(new_tmpl) = Self::append_to_template(&base, right) {
                                self.tracked_strings.insert(*r, new_tmpl.clone());
                                *value = new_tmpl; // Update AST inline
                            } else {
                                self.tracked_strings.remove(r);
                            }
                        } else {
                            self.tracked_strings.remove(r);
                        }
                    }
                    Expression::TemplateLiteral { .. } => {
                        // Re-assignment of a tracked template literal
                        self.tracked_strings.insert(*r, value.clone());
                    }
                    _ => {
                        // Destroy tracking for this register
                        self.tracked_strings.remove(r);
                    }
                }
            }
            Statement::Assign { target, value } => {
                self.visit_assign_target(target);
                self.walk_expression(value);
            }
            // Control flow: a string assigned inside a branch or a loop must not
            // be taken to hold after it (this fixed `x = x ?? "anon"` becoming
            // "anon"), nor may one arm's assignments reach the next arm.
            Statement::If {
                condition,
                then_body,
                else_body,
            } => {
                self.visit_expression(condition);
                let before = self.tracked_strings.clone();
                self.visit_statement_list(then_body);
                self.tracked_strings = before;
                self.visit_statement_list(else_body);
                self.tracked_strings.clear();
            }
            // A loop body runs again after its own assignments, so a string it
            // builds up (`s = ""; for (..) s += x`) does not have its first
            // value there. The same goes for the cases of a switch, which can
            // follow each other, and for a catch.
            Statement::While { .. }
            | Statement::DoWhile { .. }
            | Statement::For { .. }
            | Statement::ForIn { .. }
            | Statement::ForOf { .. }
            | Statement::Switch { .. }
            | Statement::TryCatch { .. } => {
                for r in assigned_registers(stmt) {
                    self.forget(r);
                }
                self.walk_statement(stmt);
                self.tracked_strings.clear();
            }
            _ => self.walk_statement(stmt),
        }
    }

    fn visit_expression(&mut self, expr: &mut Expression) {
        // Replace uses of the tracked string
        if let Some(r) = Self::get_register(expr) {
            if let Some(tmpl) = self.tracked_strings.get(&r) {
                let has_parts = matches!(
                    tmpl,
                    Expression::TemplateLiteral { expressions, .. } if !expressions.is_empty()
                );
                if !has_parts || self.use_counts.get(&r).copied().unwrap_or(0) <= 1 {
                    *expr = tmpl.clone();
                    return;
                }
            }
        }

        self.walk_expression(expr);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::Constant;

    #[test]
    fn test_propagate_string_concat() {
        // r1 = "User "
        // r2 = r1 + x
        // r3 = r2 + " connected"
        // return r3

        let stmts = vec![
            Statement::assign_reg(
                1,
                Expression::constant(Constant::String("User ".to_string())),
            ),
            Statement::assign_reg(
                2,
                Expression::binary(
                    BinaryOp::Add,
                    Expression::register(1),
                    Expression::Value(Value::Binding(Binding::Variable("x".to_string()))),
                ),
            ),
            Statement::assign_reg(
                3,
                Expression::binary(
                    BinaryOp::Add,
                    Expression::register(2),
                    Expression::constant(Constant::String(" connected".to_string())),
                ),
            ),
            Statement::Return(Some(Expression::register(3))),
        ];

        let result = propagate_concatenation(stmts);

        // r3 should be replaced in the return statement
        if let Statement::Return(Some(Expression::TemplateLiteral {
            quasis,
            expressions,
        })) = &result[3]
        {
            assert_eq!(quasis, &vec!["User ".to_string(), " connected".to_string()]);
            assert_eq!(expressions.len(), 1);
            if let Expression::Value(Value::Binding(Binding::Variable(v))) = &expressions[0] {
                assert_eq!(v, "x");
            } else {
                panic!("Expected variable x");
            }
        } else {
            panic!("Expected template literal in return array");
        }
    }

    #[test]
    fn a_string_built_in_a_loop_keeps_its_variable() {
        // r1 = ""; while (c) { r1 = r1 + x; }
        let var = |n: &str| Expression::Value(Value::Binding(Binding::Variable(n.to_string())));
        let stmts = vec![
            Statement::assign_reg(1, Expression::constant(Constant::String(String::new()))),
            Statement::While {
                condition: var("c"),
                body: vec![Statement::assign_reg(
                    1,
                    Expression::binary(BinaryOp::Add, Expression::register(1), var("x")),
                )],
            },
        ];
        let out = propagate_concatenation(stmts);
        let Statement::While { body, .. } = &out[1] else {
            panic!("{}", out[1]);
        };
        assert!(matches!(
            &body[0],
            Statement::Assign {
                value: Expression::Binary { left, .. },
                ..
            } if **left == Expression::register(1)
        ));
    }

    #[test]
    fn a_template_with_parts_is_not_copied_into_several_uses() {
        // r1 = "k"; r2 = r1 + x; f(r2); g(r2)
        let x = Expression::Value(Value::Binding(Binding::Variable("x".to_string())));
        let call = |name: &str, arg: Expression| {
            Statement::Expr(Expression::Call {
                callee: Box::new(Expression::Value(Value::Binding(Binding::Variable(
                    name.to_string(),
                )))),
                arguments: vec![arg],
            })
        };
        let stmts = vec![
            Statement::assign_reg(1, Expression::constant(Constant::String("k".to_string()))),
            Statement::assign_reg(
                2,
                Expression::binary(BinaryOp::Add, Expression::register(1), x),
            ),
            call("f", Expression::register(2)),
            call("g", Expression::register(2)),
        ];
        let out = propagate_concatenation(stmts);
        for s in &out[2..] {
            let text = s.to_string();
            assert!(
                !text.contains('`'),
                "register kept, not the template: {text}"
            );
        }
    }
}
