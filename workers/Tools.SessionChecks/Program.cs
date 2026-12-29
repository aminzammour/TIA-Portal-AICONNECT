using System;
using System.Threading;
using Tia.Worker.Common;

namespace Tia.Tools.SessionChecks
{
    /// <summary>T1 checks without TIA Portal; see the project file.</summary>
    internal static class Program
    {
        private static int _failed;

        private static int Main()
        {
            ConfirmationRules();
            RequestGateAcrossThreads();
            CompileMessageSelection();
            Console.WriteLine(_failed == 0 ? "session checks: all passed" : "session checks: " + _failed + " FAILED");
            return _failed == 0 ? 0 : 1;
        }

        private static void Check(string name, bool ok)
        {
            Console.WriteLine((ok ? "ok     " : "FAILED ") + name);
            if (!ok)
                _failed++;
        }

        /// <summary>ADR-0015 amendment 2026-12-14 (field log: "save changes?" answered Cancel while the person closed TIA).</summary>
        private static void ConfirmationRules()
        {
            // Outside a request the person answers, whatever TIA offers.
            Check("outside a request: Cancel+No offered -> unhandled",
                ConfirmationPolicy.Decide(false, false, true, true) == ConfirmationAnswer.Unhandled);
            Check("outside a request: only No offered -> unhandled",
                ConfirmationPolicy.Decide(false, false, false, true) == ConfirmationAnswer.Unhandled);
            // During a request: Cancel, else No, else unhandled (unchanged).
            Check("in a request: Cancel+No -> Cancel", ConfirmationPolicy.Decide(true, false, true, true) == ConfirmationAnswer.Cancel);
            Check("in a request: only No -> No", ConfirmationPolicy.Decide(true, false, false, true) == ConfirmationAnswer.No);
            Check("in a request: neither -> unhandled", ConfirmationPolicy.Decide(true, false, false, false) == ConfirmationAnswer.Unhandled);
            // Disconnect / worker.shutdown closing the projects of a launched TIA (also outside Guard): No, else Cancel.
            Check("closing for disconnect, outside a request: No", ConfirmationPolicy.Decide(false, true, true, true) == ConfirmationAnswer.No);
            Check("closing for disconnect, in a request: No", ConfirmationPolicy.Decide(true, true, true, true) == ConfirmationAnswer.No);
            Check("closing for disconnect, only Cancel: Cancel", ConfirmationPolicy.Decide(false, true, true, false) == ConfirmationAnswer.Cancel);
        }

        private static CompileMessage Msg(string severity, int i) =>
            new CompileMessage { Path = "PLC_1/Program blocks/FC_" + i, Severity = severity, Description = "m" + i };

        private static string Sev(int n) => n == 0 ? Severities.Error : n == 1 ? Severities.Warning : Severities.Info;

        /// <summary>
        /// Field log 2026-12-15 (compile of a large PLC: 259 warnings counted, 250 listed, no signal): the same cases as the
        /// Rust reference tia_protocol::compile (fake worker), so both workers select alike.
        /// </summary>
        private static void CompileMessageSelection()
        {
            // Under the cap: TIA's order, not truncated, totals = listed.
            var s = new CompileMessageSelector(10);
            var order = new[] { 2, 0, 1, 2, 0 };
            for (var i = 0; i < order.Length; i++)
                s.Add(Msg(Sev(order[i]), i));
            var m = s.Finish(out var l);
            Check("compile list under the cap keeps TIA's order", string.Join(",", m.ConvertAll(x => x.Description)) == "m0,m1,m2,m3,m4");
            Check("compile list under the cap is not truncated", !l.Truncated && l.Total.Error == 2 && l.Total.Warning == 1 && l.Total.Info == 2 && l.Listed.Info == 2);

            // Over the cap: errors, then warnings, then info; totals of everything; explicit truncation.
            s = new CompileMessageSelector(4);
            order = new[] { 2, 2, 1, 2, 0, 1, 1, 0, 2 };
            for (var i = 0; i < order.Length; i++)
                s.Add(Msg(Sev(order[i]), i));
            m = s.Finish(out l);
            Check("compile list over the cap: errors first, then warnings",
                string.Join(",", m.ConvertAll(x => x.Severity + ":" + x.Description)) == "error:m4,error:m7,warning:m2,warning:m5");
            Check("compile list over the cap: truncated with totals per severity",
                l.Truncated && l.Max == 4 && l.Total.Error == 2 && l.Total.Warning == 3 && l.Total.Info == 4 &&
                l.Listed.Error == 2 && l.Listed.Warning == 2 && l.Listed.Info == 0 && l.Filter == "all");

            // The field shape in numbers: 1229 info first, then 259 warnings: every warning is listed.
            s = new CompileMessageSelector();
            for (var i = 0; i < 1229; i++)
                s.Add(Msg(Severities.Info, i));
            for (var i = 0; i < 259; i++)
                s.Add(Msg(Severities.Warning, 1229 + i));
            m = s.Finish(out l);
            Check("1229 info + 259 warnings: all 259 warnings listed, 741 info, truncated",
                m.Count == 1000 && l.Listed.Warning == 259 && l.Listed.Info == 741 && l.Total.Info == 1229 && l.Truncated);

            // Filter: only errors listed, everything counted, not truncated when every error is there.
            s = new CompileMessageSelector(null, "error");
            order = new[] { 2, 0, 1, 2 };
            for (var i = 0; i < order.Length; i++)
                s.Add(Msg(Sev(order[i]), i));
            m = s.Finish(out l);
            Check("severity filter error lists errors only and counts all",
                m.Count == 1 && !l.Truncated && l.Total.Info == 2 && l.Total.Warning == 1 && l.Filter == "error");

            // Depth limit and unlisted messages are signalled; max is clamped; unknown filters refused.
            s = new CompileMessageSelector();
            s.Add(Msg(Severities.Info, 0));
            s.MarkDepthLimited();
            s.Finish(out l);
            Check("depth limit signals truncation", l.Truncated && l.DepthLimited);
            s = new CompileMessageSelector();
            s.AddUnlisted(Severities.Warning, 3);
            m = s.Finish(out l);
            Check("unlisted messages are counted and signal truncation", m.Count == 0 && l.Truncated && l.Total.Warning == 3);
            new CompileMessageSelector(0).Finish(out l);
            var min = l.Max;
            new CompileMessageSelector(5000).Finish(out l);
            Check("max is clamped to 1..1000", min == 1 && l.Max == 1000);
            var refused = false;
            try { new CompileMessageSelector(null, "fatal"); }
            catch (ArgumentException) { refused = true; }
            Check("unknown severity filter is refused", refused && CompileMessageSelector.IsFilter("warning") && !CompileMessageSelector.IsFilter("fatal"));
        }

        /// <summary>The counter is entered on one thread and read on others (TiaPortal events arrive on other threads).</summary>
        private static void RequestGateAcrossThreads()
        {
            var gate = new RequestGate();
            Check("idle gate is not active", !gate.Active);
            bool? seen = null;
            gate.Enter();
            var t = new Thread(() => seen = gate.Active);
            t.Start();
            t.Join();
            Check("an entered request is seen from another thread", seen == true);
            gate.Leave();
            t = new Thread(() => seen = gate.Active);
            t.Start();
            t.Join();
            Check("a left request is not active on another thread", seen == false);
            gate.Enter();
            gate.Enter();
            gate.Leave();
            Check("nested requests: still active after one leave", gate.Active);
            gate.Leave();
            gate.Leave(); // an extra leave never makes the gate negative
            gate.Enter();
            Check("an extra leave does not hide the next request", gate.Active);
            gate.Leave();
            // Concurrent enters / leaves from the pool balance out.
            var g2 = new RequestGate();
            var done = new CountdownEvent(8);
            for (var i = 0; i < 8; i++)
                ThreadPool.QueueUserWorkItem(_ =>
                {
                    for (var k = 0; k < 10000; k++)
                    {
                        g2.Enter();
                        g2.Leave();
                    }
                    done.Signal();
                });
            done.Wait();
            Check("concurrent enter/leave balance out", !g2.Active);
        }
    }
}
