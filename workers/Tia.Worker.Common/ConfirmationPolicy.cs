using System.Threading;

namespace Tia.Worker.Common
{
    /// <summary>How the worker answers a TIA Portal confirmation (<c>TiaPortal.Confirmation</c>).</summary>
    public enum ConfirmationAnswer
    {
        /// <summary>Not answered (<c>IsHandled</c> stays false): TIA Portal shows its own dialog to the person.</summary>
        Unhandled,
        Cancel,
        No,
    }

    /// <summary>
    /// Who answers a TIA Portal confirmation (ADR-0015 amendment 2026-12-14). Without Siemens types, so the decision
    /// is testable without TIA Portal (workers/Tools.SessionChecks).
    /// <list type="bullet">
    /// <item>While the worker closes the projects of a TIA Portal it launched for <c>session.disconnect</c> /
    /// <c>worker.shutdown</c>: "save changes?" is answered No (discard), else Cancel.</item>
    /// <item>During a worker request (the confirmation comes from our own Openness call): Cancel, else No; the
    /// request then fails with TIA_DIALOG_BLOCKED carrying the dialog text.</item>
    /// <item>Outside a request the confirmation comes from the person working in the TIA Portal user interface
    /// (field log 2026-12-14: closing TIA Portal with unsaved changes was answered Cancel three times by the worker,
    /// so the person could neither close nor save): it is never answered, TIA Portal asks the person.</item>
    /// </list>
    /// </summary>
    public static class ConfirmationPolicy
    {
        public static ConfirmationAnswer Decide(bool inRequest, bool closingForDisconnect, bool cancelOffered, bool noOffered)
        {
            if (closingForDisconnect && noOffered)
                return ConfirmationAnswer.No;
            if (!inRequest && !closingForDisconnect)
                return ConfirmationAnswer.Unhandled;
            if (cancelOffered)
                return ConfirmationAnswer.Cancel;
            if (noOffered)
                return ConfirmationAnswer.No;
            return ConfirmationAnswer.Unhandled;
        }
    }

    /// <summary>
    /// Counts the worker requests in progress. Entered and left on the Openness thread (<c>Guard</c>); read by
    /// TiaPortal event handlers, which run on other threads (field log: t6 / t24 while requests run on t3).
    /// </summary>
    public sealed class RequestGate
    {
        private int _depth;

        public void Enter() => Interlocked.Increment(ref _depth);

        public void Leave()
        {
            if (Interlocked.Decrement(ref _depth) < 0)
                Interlocked.Exchange(ref _depth, 0);
        }

        /// <summary>True while at least one request is in progress.</summary>
        public bool Active => Volatile.Read(ref _depth) > 0;
    }
}
