use mlua::{Lua, Table};

fn harness() -> Lua {
    let lua = Lua::new();
    let retry: Table = lua
        .load(include_str!(
            "../../../examples/nefor-agent/runtime/mag-retry.lua"
        ))
        .eval()
        .unwrap();
    lua.globals().set("retry", retry).unwrap();
    lua.load(
        r#"
        local replies = {}
        local receive = retry.new(function(body) replies[#replies + 1] = body end)

        local function size(t)
          local n = 0
          for _ in pairs(t) do n = n + 1 end
          return n
        end

        function fire(run, node, maximum, expected)
          local index = #replies + 1
          local firing = "firing:" .. index
          local input = { index = index }
          receive({ kind = "graph.node.retry_gate", run_id = run, node_id = node,
            firing_id = firing, params = { max_retries = maximum }, input = input })
          assert(#replies == index)
          local done = replies[index]
          assert(size(done) == 5 and done.kind == "graph.node.done")
          assert(done.run_id == run and done.node_id == node and done.firing_id == firing)
          if expected then
            assert(size(done.output) == 2 and done.output.wire == "nefor.retry.Result")
            local decision = done.output.value
            assert(size(decision) == 2 and decision.constructor == expected)
            assert(rawequal(decision.value, input))
          else
            assert(done.error == "retry-gate '" .. node .. "': max_retries must be a non-negative integer")
          end
          receive(done)
          assert(#replies == index)
        end

        function repeat_gate(run, node, id, expected)
          local count = #replies
          receive({ kind = "graph.node.retry_gate", run_id = run, node_id = node,
            firing_id = id, params = { max_retries = 2 }, input = id })
          if expected then
            assert(#replies == count + 1 and replies[count + 1].output.value.constructor == expected)
          else
            assert(#replies == count)
          end
        end

        function cancel(run, node, reason)
          local count = #replies
          receive({ kind = "graph.node.cancel", run_id = run, node_id = node, reason = reason })
          assert(#replies == count)
        end
        "#,
    )
    .exec()
    .unwrap();
    lua
}

#[test]
fn retry_gate_obeys_budgets_and_preserves_payload_identity() {
    harness()
        .load(
            r#"
            for _, maximum in ipairs({0, 1, 3}) do
              local run = "run:" .. maximum
              for _ = 1, maximum do fire(run, "gate", maximum, "Continue") end
              fire(run, "gate", maximum, "Exhausted")
              fire(run, "gate", maximum, "Exhausted")
              fire(run, "gate", maximum, "Exhausted")
            end
            fire("invalid", "negative", -1, nil)
            fire("invalid", "fractional", 1.5, nil)
            "#,
        )
        .exec()
        .unwrap();
}

#[test]
fn retry_gate_keeps_budgets_across_interrupt_and_retires_only_one_instance() {
    harness()
        .load(
            r#"
            cancel("unused", "gate", "retired")
            fire("a", "gate", 1, "Continue")
            fire("b", "gate", 1, "Continue")
            fire("a", "other", 1, "Continue")
            cancel("a", "gate", "interrupt")
            fire("a", "gate", 1, "Exhausted")
            cancel("a", "gate", "retired")
            fire("b", "gate", 1, "Exhausted")
            fire("a", "other", 1, "Exhausted")
            fire("a", "gate", 1, "Continue")
            "#,
        )
        .exec()
        .unwrap();
}

#[test]
fn retry_gate_counts_a_firing_once_until_retirement() {
    harness()
        .load(
            r#"
            repeat_gate("a", "gate", "1", "Continue")
            repeat_gate("a", "gate", "1")
            repeat_gate("b", "gate", "1", "Continue")
            repeat_gate("a", "other", "1", "Continue")
            cancel("a", "gate", "interrupt")
            repeat_gate("a", "gate", "1")
            repeat_gate("a", "gate", "2", "Continue")
            repeat_gate("a", "gate", "3", "Exhausted")
            repeat_gate("a", "gate", "3")
            cancel("a", "gate", "retired")
            repeat_gate("a", "gate", "1", "Continue")
            repeat_gate("b", "gate", "1")
            repeat_gate("a", "other", "1")
            "#,
        )
        .exec()
        .unwrap();
}
