using System;
using Newtonsoft.Json.Linq;
using Tia.Worker.Common;

namespace Tia.Worker.Handlers
{
    /// <summary>
    /// Registers handlers with the checks every method shares, in the fake worker's order (after params
    /// binding): capability (UNSUPPORTED_ON_VERSION) -> handler (which checks connection, then project).
    /// Around the handler it maps Openness failures:
    /// <list type="bullet">
    /// <item>a TIA confirmation raised during the call (answered Cancel/No by <see cref="SessionState"/>) turns
    /// a failure into TIA_DIALOG_BLOCKED (retryable) with caption/text in details;</item>
    /// <item><c>NonRecoverableException</c> marks the session degraded and blocks further calls until
    /// disconnect; <c>EngineeringTargetInvocationException</c> (the call failed inside TIA) marks it degraded
    /// for status reporting only. Both stay OPENNESS_EXCEPTION (ErrorMapper).</item>
    /// <item>a failure that says "not supported in online mode" (<see cref="OnlineModeFailure"/>, outside online.* and
    /// sim.*) becomes PLC_ONLINE and does not degrade the session (ADR-0026).</item>
    /// </list>
    /// </summary>
    internal sealed class Guard
    {
        private readonly Dispatcher _d;
        private readonly SessionState _s;

        public Guard(Dispatcher d, SessionState s)
        {
            _d = d;
            _s = s;
        }

        /// <summary><paramref name="capability"/> null: the handler checks its own capability (blocks.export).</summary>
        public void Register<TP, TR>(string method, string capability, Func<TP, RequestContext, TR> handler)
            where TP : class, new()
        {
            _d.Register<TP, TR>(method, (p, ctx) =>
            {
                if (capability != null)
                    RequireCapability(capability);
                return Run(method, () => EditTransactions.Run(_s, method, p, () => handler(p, ctx)));
            });
        }

        public static void RequireCapability(string key)
        {
            var caps = WorkerHandlers.Capabilities();
            if (!caps.TryGetValue(key, out var c))
                throw new WorkerException(TiaCodes.Internal, "unknown capability `" + key + "`");
            if (c.Status == CapabilityStatus.Supported)
                return;
            throw new WorkerException(TiaCodes.UnsupportedOnVersion, "`" + key + "` is not supported on " + WorkerInfo.TiaVersion,
                details: new JObject
                {
                    ["capability"] = key,
                    ["tia_version"] = WorkerInfo.TiaVersion,
                    ["reason"] = c.Reason,
                    ["min_version"] = c.MinVersion,
                });
        }

        private TR Run<TR>(string method, Func<TR> f)
        {
            // ADR-0015 amendment 2026-12-14: only while a request runs is a TIA confirmation ours to answer.
            _s.EnterRequest();
            try
            {
                return RunInRequest(method, f);
            }
            finally
            {
                _s.LeaveRequest();
            }
        }

        private TR RunInRequest<TR>(string method, Func<TR> f)
        {
            _s.ResetDialog();
            try
            {
                // ADR-0019 amendment 2026-12-14: forget an exited TIA Portal / a project closed in TIA Portal first.
                _s.Refresh();
                var r = f();
                _s.ClearRecoverableDegradation();
                var late = _s.TakeDialog();
                if (late != null)
                    _s.Log.Warn("a TIA confirmation was answered during a successful call: " + late.Caption);
                return r;
            }
            catch (WorkerException)
            {
                throw;
            }
            catch (Exception e)
            {
                var root = Unwrap(e);
                // ADR-0026: "not supported in online mode" is the project's online state, not a degraded session.
                // online.* / sim.* work online by design: their failures keep their own mapping.
                var onlineMode = !method.StartsWith("online.", StringComparison.Ordinal) &&
                                 !method.StartsWith("sim.", StringComparison.Ordinal) &&
                                 !HasType(root, "Siemens.Engineering.NonRecoverableException") &&
                                 SessionState.IsOpenness(root) && OnlineModeFailure.Matches(root);
                var nonRecoverable = HasType(root, "Siemens.Engineering.NonRecoverableException");
                if (nonRecoverable)
                    _s.MarkDegraded(root.Message, nonRecoverable: true);
                else if (!onlineMode && HasType(root, "Siemens.Engineering.EngineeringTargetInvocationException"))
                    _s.MarkDegraded(root.Message, nonRecoverable: false);

                // ADR-0019 amendment 2026-12-14: the call failed because TIA Portal exited (crash, or closed by the
                // person) or because the project was closed in TIA Portal: say that, forget what is gone.
                if (nonRecoverable || SessionState.IsDisposedFailure(root))
                {
                    if (_s.SettleExit(method, root.Message, nonRecoverable ? TimeSpan.FromSeconds(3) : TimeSpan.FromSeconds(1)))
                    {
                        _s.TakeDialog();
                        throw _s.LostError(root);
                    }
                    if (!nonRecoverable && !_s.PortalGone && _s.ProjectDisposed())
                    {
                        _s.ForgetClosedProject();
                        _s.TakeDialog();
                        throw _s.NoProjectError(root);
                    }
                }

                var dialog = _s.TakeDialog();
                if (dialog != null)
                {
                    throw new WorkerException(TiaCodes.TiaDialogBlocked,
                        "a TIA Portal dialog interrupted the call: " + (dialog.Caption ?? "") + (string.IsNullOrEmpty(dialog.Text) ? "" : ": " + dialog.Text),
                        "the dialog was answered with " + (dialog.AnsweredWith ?? "nothing (unhandled)") +
                        "; resolve the cause in TIA Portal, then retry",
                        SessionState.DialogDetails(dialog), inner: root);
                }
                if (onlineMode)
                    throw OnlineModeFailure.Create(null, method, root);
                throw;
            }
        }

        private static Exception Unwrap(Exception e)
        {
            while ((e is System.Reflection.TargetInvocationException || e is AggregateException) && e.InnerException != null)
                e = e.InnerException;
            return e;
        }

        private static bool HasType(Exception e, string fullName)
        {
            for (var t = e.GetType(); t != null; t = t.BaseType)
                if (t.FullName == fullName)
                    return true;
            return false;
        }
    }
}
