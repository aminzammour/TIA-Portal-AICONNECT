using System;
using System.Collections.Generic;
using System.Linq;
using System.Reflection;
using Newtonsoft.Json;
using Tia.Worker.Common;
using Tia.Worker.Handlers.Compat;

namespace Tia.Worker.Handlers
{
    /// <summary>
    /// ADR-0020 (edit strategy <c>direct</c>): with <c>session.configure {transactions:true}</c> every transactional
    /// write method runs inside <c>TiaPortal.ExclusiveAccess(label)</c> + <c>ExclusiveAccess.Transaction(project,
    /// label)</c>, label <c>tia-mcp: &lt;method&gt; &lt;target&gt;</c>:
    /// <list type="bullet">
    /// <item>success: <c>CommitOnDispose()</c> -> one undo step in TIA Portal named after the label;</item>
    /// <item>failure (exception): the transaction is disposed without commit -> TIA rolls the call's changes back;</item>
    /// <item>success but <c>CanCommit</c> false (an Openness exception inside the call was caught and handled, which
    /// poisons the transaction): the transaction is rolled back and the call runs again without one;</item>
    /// <item>a handler that must call something not allowed inside a transaction (compile) calls
    /// <see cref="LeaveForNonTransactional"/> first: the changes so far are committed (one undo step) and the rest of
    /// the call runs without transaction and without exclusive access.</item>
    /// </list>
    /// Methods not allowed inside a transaction (help topic "Transaction handling": compile, save, open, close, ...;
    /// "Import of CAx data": not inside ExclusiveAccess) run as before and are counted as <c>not_transactional</c>.
    /// Dry runs change nothing and run without transaction. Everything runs on the single Openness thread.
    /// </summary>
    internal static class EditTransactions
    {
        /// <summary>Write methods that run inside a transaction when transactions are enabled.</summary>
        private static readonly HashSet<string> Transactional = new HashSet<string>(StringComparer.Ordinal)
        {
            "tags.create_tag", "tags.delete_tag", "tags.create_table", "tags.rename_table", "tags.delete_table",
            "tags.set_tag", "tags.rename_tag", "tags.create_tags_bulk", "tags.delete_tags_bulk",
            "tags.create_constant", "tags.delete_constant",
            "blocks.create_from_source", "blocks.import_xml", "blocks.import_sd", "blocks.delete", "blocks.rename",
            "udt.delete", "db.create_instance", "db.set_start_values",
            "hw.set_attributes", "hw.create_device", "hw.plug_module", "hw.move", "hw.unplug", "hw.delete_device",
            "hw.rename", "hw.create_subnet", "hw.connect_interface", "hw.create_io_system", "hw.assign_to_io_system",
            "hw.disconnect_interface", "hw.unassign_from_io_system", "hw.delete_network",
            "object.set_attributes", "object.invoke",
            "lib.create_master_copy", "lib.instantiate",
            "tags.set_tags_bulk", "tags.import_table",
        };

        /// <summary>Write methods that never run inside a transaction (not allowed there, or they replace the project).</summary>
        private static readonly HashSet<string> NotAllowed = new HashSet<string>(StringComparer.Ordinal)
        {
            "plc.compile", "hw.compile", "hw.import_aml", "hw.import_hwd_yaml", "session.save",
            "session.create_project", "session.retrieve_archive", "snapshot.create", "snapshot.restore",
        };

        /// <summary><c>object.invoke</c> members that must not run inside a transaction (help topic "Transaction handling").</summary>
        private static readonly string[] InvokeNotAllowedPrefixes =
        {
            "Compile", "Save", "Close", "Open", "Archive", "Retrieve", "GoOnline", "GoOffline", "Download", "Upload",
            "ImportCaxData", "ExportCaxData", "ProjectText", "ExportProjectTexts", "ImportProjectTexts", "Upgrade",
        };

        private const int MaxLabel = 200;

        private sealed class Scope
        {
            public IDisposable Access;
            public IDisposable Transaction;
            public string Label;
            public string Method;
            public SessionState Session;
            public bool Left;
        }

        /// <summary>Thrown inside a transaction to roll it back and run the call again without one.</summary>
        private sealed class RetryWithoutTransaction : Exception
        {
            public RetryWithoutTransaction(string why) : base(why) { }
        }

        private static readonly object Lock = new object();
        private static readonly TransactionStats Counters = new TransactionStats();
        [ThreadStatic] private static Scope _current;

        /// <summary>Counters for <c>session.status.transactions</c>.</summary>
        public static TransactionStats Stats(bool enabled)
        {
            lock (Lock)
            {
                return new TransactionStats
                {
                    Enabled = enabled,
                    Committed = Counters.Committed,
                    RolledBack = Counters.RolledBack,
                    RetriedWithoutTransaction = Counters.RetriedWithoutTransaction,
                    NotTransactional = Counters.NotTransactional,
                    Last = Counters.Last == null ? null : new TransactionRecord { Method = Counters.Last.Method, Label = Counters.Last.Label, Outcome = Counters.Last.Outcome },
                };
            }
        }

        private static void Record(string method, string label, string outcome)
        {
            lock (Lock)
            {
                switch (outcome)
                {
                    case TransactionOutcomes.Committed: Counters.Committed++; break;
                    case TransactionOutcomes.RolledBack: Counters.RolledBack++; break;
                    case TransactionOutcomes.RetriedWithoutTransaction: Counters.RetriedWithoutTransaction++; break;
                    default: Counters.NotTransactional++; break;
                }
                Counters.Last = new TransactionRecord { Method = method, Label = label, Outcome = outcome };
            }
        }

        /// <summary>Runs <paramref name="call"/> for <paramref name="method"/> with params <paramref name="p"/>.</summary>
        public static TR Run<TR>(SessionState session, string method, object p, Func<TR> call)
        {
            if (!session.TransactionsEnabled || _current != null || IsDryRun(p))
                return call();
            var label = Label(method, p);
            if (NotAllowed.Contains(method) || (method == "object.invoke" && InvokeNotAllowed(p)))
            {
                var r0 = call();
                Record(method, label, TransactionOutcomes.NotTransactional);
                return r0;
            }
            // A lost connection (TiaPortal disposed): the handler reports it (RequirePortal); no ExclusiveAccess on a
            // disposed object (ADR-0019 amendment 2026-12-14).
            if (!Transactional.Contains(method) || session.Portal == null || session.Project == null || session.PortalGone)
                return call();

            var compat = CompatLayer.Current.Transactions;
            var scope = new Scope { Label = label, Method = method, Session = session };
            scope.Access = compat.ExclusiveAccess(session.Portal, label);
            try
            {
                scope.Transaction = compat.Begin(scope.Access, session.Project, label);
            }
            catch
            {
                Dispose(scope.Access, session);
                throw;
            }
            _current = scope;
            TR result;
            try
            {
                result = call();
            }
            catch (RetryWithoutTransaction e)
            {
                _current = null;
                Close(scope, commit: false, session);
                session.Log.Warn("transaction `" + label + "` rolled back (" + e.Message + "); running the call again without a transaction");
                var r1 = call();
                Record(method, label, TransactionOutcomes.RetriedWithoutTransaction);
                return r1;
            }
            catch
            {
                _current = null;
                var wasCommitted = scope.Left;
                Close(scope, commit: false, session);
                if (!wasCommitted)
                {
                    session.Log.Info("transaction `" + label + "` rolled back (the call failed)");
                    Record(method, label, TransactionOutcomes.RolledBack);
                }
                else
                {
                    Record(method, label, TransactionOutcomes.Committed);
                }
                throw;
            }
            _current = null;
            if (scope.Left)
            {
                Record(method, label, TransactionOutcomes.Committed);
                return result;
            }
            if (TryCommit(scope, session, out var why))
            {
                session.Log.Info("transaction `" + label + "` committed");
                Record(method, label, TransactionOutcomes.Committed);
                return result;
            }
            session.Log.Warn("transaction `" + label + "` could not be committed (" + why + "); running the call again without a transaction");
            var r2 = call();
            Record(method, label, TransactionOutcomes.RetriedWithoutTransaction);
            return r2;
        }

        /// <summary>
        /// Called by a handler before something that is not allowed inside a transaction (compile): commits the
        /// changes so far as one undo step and ends the exclusive access. Without an open transaction it does nothing.
        /// If the transaction cannot be committed, the call is rolled back and runs again without a transaction.
        /// </summary>
        public static void LeaveForNonTransactional(string what)
        {
            var scope = _current;
            if (scope == null || scope.Left)
                return;
            var session = scope.Session;
            if (!TryCommit(scope, session, out var why))
                throw new RetryWithoutTransaction(why + " before " + what);
            scope.Left = true;
            session.Log.Info("transaction `" + scope.Label + "` committed before " + what + "; the rest of the call runs without a transaction");
        }

        /// <summary>CommitOnDispose + dispose; false (and rolled back) when TIA refuses the commit.</summary>
        private static bool TryCommit(Scope scope, SessionState session, out string why)
        {
            var compat = CompatLayer.Current.Transactions;
            why = null;
            try
            {
                if (!compat.CanCommit(scope.Transaction))
                {
                    why = "TIA reports CanCommit = false (an Openness exception inside the call was handled)";
                    Close(scope, commit: false, session);
                    return false;
                }
                compat.CommitOnDispose(scope.Transaction);
                scope.Transaction.Dispose();
                scope.Transaction = null;
                Dispose(scope.Access, session);
                scope.Access = null;
                return true;
            }
            catch (Exception e) when (SessionState.IsOpenness(e) || e is InvalidOperationException)
            {
                why = "commit failed: " + e.Message;
                Close(scope, commit: false, session);
                return false;
            }
        }

        /// <summary>Disposes the transaction (rollback unless committed) and the exclusive access; never throws.</summary>
        private static void Close(Scope scope, bool commit, SessionState session)
        {
            if (scope.Transaction != null)
            {
                try
                {
                    if (commit)
                        CompatLayer.Current.Transactions.CommitOnDispose(scope.Transaction);
                    scope.Transaction.Dispose();
                }
                catch (Exception e) when (SessionState.IsOpenness(e) || e is InvalidOperationException)
                {
                    session.Log.Warn("disposing transaction `" + scope.Label + "` failed: " + e.Message);
                }
                scope.Transaction = null;
            }
            Dispose(scope.Access, session);
            scope.Access = null;
            scope.Left = true;
        }

        private static void Dispose(IDisposable d, SessionState session)
        {
            if (d == null)
                return;
            try
            {
                d.Dispose();
            }
            catch (Exception e) when (SessionState.IsOpenness(e) || e is InvalidOperationException)
            {
                session.Log.Warn("disposing the exclusive access failed: " + e.Message);
            }
        }

        // ------------------------------------------------------------------------------------------
        // params inspection (reflection over the DTO's JSON property names)

        private static object Prop(object p, string json)
        {
            if (p == null)
                return null;
            foreach (var prop in p.GetType().GetProperties(BindingFlags.Public | BindingFlags.Instance))
            {
                var attr = prop.GetCustomAttribute<JsonPropertyAttribute>();
                if (attr != null && attr.PropertyName == json)
                    return prop.GetValue(p);
            }
            return null;
        }

        private static bool IsDryRun(object p) => Prop(p, "dry_run") is bool b && b;

        private static bool InvokeNotAllowed(object p)
        {
            var name = Prop(p, "method") as string ?? "";
            return InvokeNotAllowedPrefixes.Any(x => name.StartsWith(x, StringComparison.Ordinal));
        }

        /// <summary><c>tia-mcp: &lt;method&gt; &lt;target&gt;</c> (at most 200 characters; TIA requires a non-empty text).</summary>
        internal static string Label(string method, object p)
        {
            var parts = new List<string>();
            foreach (var key in new[] { "path", "table", "parent", "plc", "device" })
            {
                var v = Prop(p, key)?.ToString();
                if (!string.IsNullOrEmpty(v))
                {
                    parts.Add(v);
                    break;
                }
            }
            foreach (var key in new[] { "name", "file_name", "method" })
            {
                var v = Prop(p, key)?.ToString();
                if (!string.IsNullOrEmpty(v))
                {
                    parts.Add(v);
                    break;
                }
            }
            var label = "tia-mcp: " + method + (parts.Count > 0 ? " " + string.Join(" ", parts) : "");
            return label.Length <= MaxLabel ? label : label.Substring(0, MaxLabel - 1) + "…";
        }
    }
}
