//! Leaving nested statements: `break`, `continue`, `return` and `finally`.

use super::*;

/// Something around the code being compiled that a jump out has to deal with.
pub(super) enum Control {
    /// Where `break` can go: a loop, `switch` or labelled statement.
    Break { labels: Vec<Name>, unlabeled: bool, jumps: Vec<usize> },
    /// Where `continue` can go.
    Continue { labels: Vec<Name>, jumps: Vec<usize> },
    /// An environment to leave.
    Environment,
    /// An exception handler to remove.
    Handler,
    /// An iterator to close, together with its handler. Its three locals.
    Iterator { slot: u32, is_async: bool, scope: ScopeId },
    /// A `finally` block to run first. The locals hold why and with what value.
    Finally { slot: u32, exits: Vec<Exit>, jumps: Vec<usize> },
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Exit {
    Break(Option<Name>),
    Continue(Option<Name>),
    /// With the value in the return slot.
    Return,
}

impl Exit {
    fn stops_at(self, control: &Control) -> bool {
        match (self, control) {
            (Self::Break(None), Control::Break { unlabeled, .. }) => *unlabeled,
            (Self::Break(Some(label)), Control::Break { labels, .. })
            | (Self::Continue(Some(label)), Control::Continue { labels, .. }) => labels.contains(&label),
            (Self::Continue(None), Control::Continue { .. }) => true,
            _ => false,
        }
    }
}

impl Compiler<'_> {
    /// Emits the way out to where `exit` leads.
    pub(super) fn exit(&mut self, exit: Exit) -> Result<()> {
        let outer_scope = self.scope;
        for index in (0..self.unit.control.len()).rev() {
            if exit == Exit::Return
                && !self.unit.control[..=index]
                    .iter()
                    .any(|c| matches!(c, Control::Finally { .. } | Control::Iterator { .. }))
            {
                // Nothing is left to do in the environments and handlers around.
                break;
            }
            let control = &mut self.unit.control[index];
            if exit.stops_at(control) {
                let jump = self.emit(Op::Jump(0));
                if let Control::Break { jumps, .. } | Control::Continue { jumps, .. } =
                    &mut self.unit.control[index]
                {
                    jumps.push(jump);
                }
                self.scope = outer_scope;
                return Ok(());
            }
            match control {
                Control::Break { .. } | Control::Continue { .. } => {}
                Control::Environment => {
                    self.emit(Op::PopEnv);
                }
                Control::Handler => {
                    self.emit(Op::PopTry);
                }
                Control::Iterator { slot, is_async, scope } => {
                    let (slot, is_async) = (*slot, *is_async);
                    self.scope = *scope;
                    self.emit(Op::PopTry);
                    // Code after this still belongs inside the loop.
                    let rest = self.unit.control.split_off(index);
                    self.close_iterator(slot, is_async);
                    self.unit.control.extend(rest);
                }
                Control::Finally { slot, exits, .. } => {
                    let position = exits.iter().position(|e| *e == exit).unwrap_or_else(|| {
                        exits.push(exit);
                        exits.len() - 1
                    });
                    let slot = *slot;
                    self.emit(Op::PopTry);
                    self.emit(Op::Int(FINALLY_THROW + 1 + position as i32));
                    self.emit(Op::StoreLocal(slot));
                    let jump = self.emit(Op::Jump(0));
                    if let Control::Finally { jumps, .. } = &mut self.unit.control[index] {
                        jumps.push(jump);
                    }
                    self.scope = outer_scope;
                    return Ok(());
                }
            }
        }
        // Only `return` leaves everything.
        let slot = self.return_slot()?;
        self.emit(Op::LoadLocal(slot));
        self.finish_return();
        self.scope = outer_scope;
        Ok(())
    }

    pub(super) fn return_slot(&mut self) -> Result<u32> {
        if let Some(slot) = self.unit.return_slot {
            return Ok(slot);
        }
        let slot = self.new_local()?;
        self.unit.return_slot = Some(slot);
        Ok(slot)
    }

    /// Returns the value on the stack, running `finally` blocks on the way.
    pub(super) fn return_value(&mut self) -> Result<()> {
        let must_unwind =
            self.unit.control.iter().any(|c| matches!(c, Control::Finally { .. } | Control::Iterator { .. }));
        if !must_unwind {
            self.finish_return();
            return Ok(());
        }
        let slot = self.return_slot()?;
        self.emit(Op::StoreLocal(slot));
        self.exit(Exit::Return)
    }

    pub(super) fn finish_return(&mut self) {
        let derived = self.unit.id.is_some_and(|f| self.ast[f].kind == FunctionKind::DerivedConstructor);
        if derived {
            let variable = self.lookup(Name::THIS_BINDING, u32::MAX);
            self.load_static(variable, false);
            self.emit(Op::ReturnDerived);
            return;
        }
        self.emit(Op::Return);
    }

    /// Compiles `body` so that `finalizer` runs however it is left. The two
    /// locals from `slot` say why.
    pub(super) fn with_finally(
        &mut self,
        body: impl FnOnce(&mut Self) -> Result<()>,
        finalizer: impl FnOnce(&mut Self, u32) -> Result<()>,
    ) -> Result<()> {
        let slot = self.new_locals(2)?;
        let handler = self.emit(Op::PushTry(0));
        self.unit.control.push(Control::Finally { slot, exits: Vec::new(), jumps: Vec::new() });
        body(self)?;
        let Some(Control::Finally { exits, jumps, .. }) = self.unit.control.pop() else {
            unreachable!("controls are pushed and popped in pairs");
        };
        self.emit(Op::PopTry);
        self.emit(Op::Int(FINALLY_NORMAL));
        self.emit(Op::StoreLocal(slot));
        let normal = self.emit(Op::Jump(0));
        self.patch(handler);
        self.emit(Op::StoreLocal(slot + 1));
        self.emit(Op::Int(FINALLY_THROW));
        self.emit(Op::StoreLocal(slot));
        self.patch(normal);
        self.patch_all(jumps);
        // A `return` that the finalizer itself gives up must not change the value.
        let saved = if exits.contains(&Exit::Return) { Some(self.new_local()?) } else { None };
        if let Some(saved) = saved {
            let slot = self.return_slot()?;
            self.emit(Op::LoadLocal(slot));
            self.emit(Op::StoreLocal(saved));
        }
        finalizer(self, slot)?;
        if let Some(saved) = saved {
            let slot = self.return_slot()?;
            self.emit(Op::LoadLocal(saved));
            self.emit(Op::StoreLocal(slot));
        }
        self.emit(Op::EndFinally(slot));
        for (index, exit) in exits.into_iter().enumerate() {
            self.emit(Op::LoadLocal(slot));
            self.emit(Op::Int(FINALLY_THROW + 1 + index as i32));
            let skip = self.emit(Op::JumpUnless { op: BinaryOp::StrictEq, target: 0 });
            self.exit(exit)?;
            self.patch(skip);
        }
        Ok(())
    }

    /// Closes the iterator in `slot` on a normal way out.
    pub(super) fn close_iterator(&mut self, slot: u32, is_async: bool) {
        if !is_async {
            self.emit(Op::IteratorClose(slot));
            return;
        }
        self.emit(Op::IteratorReturn(slot));
        let none = self.emit(Op::JumpIfEmptyPop(0));
        self.emit(Op::Await);
        self.emit(Op::CheckObject);
        self.emit(Op::Pop);
        self.patch(none);
    }

    /// Runs `body` so that an exception in it closes the iterator in `slot`.
    pub(super) fn with_iterator(
        &mut self,
        slot: u32,
        is_async: bool,
        body: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<()> {
        let handler = self.emit(Op::PushTry(0));
        self.unit.control.push(Control::Iterator { slot, is_async, scope: self.scope });
        body(self)?;
        self.unit.control.pop();
        self.emit(Op::PopTry);
        let end = self.emit(Op::Jump(0));
        self.patch(handler);
        if is_async {
            // Whatever goes wrong while closing gives way to the first exception.
            let inner = self.emit(Op::PushTry(0));
            self.emit(Op::IteratorReturn(slot));
            let none = self.emit(Op::JumpIfEmptyPop(0));
            self.emit(Op::Await);
            self.emit(Op::Pop);
            self.patch(none);
            self.emit(Op::PopTry);
            self.emit(Op::Throw);
            self.patch(inner);
            self.emit(Op::Pop);
            self.emit(Op::Throw);
        } else {
            self.emit(Op::IteratorCloseThrow(slot));
        }
        self.patch(end);
        Ok(())
    }
}
