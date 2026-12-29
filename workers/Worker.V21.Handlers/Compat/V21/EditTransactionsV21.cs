#if TIA_V21
using System;
using Siemens.Engineering;
using Tia.Worker.Common;

// ADR-0020. Members checked against coverage/raw/V21.inventory.json and the Openness help topics "Exclusive access"
// and "Transaction handling" (docs/verified-facts.md): TiaPortal.ExclusiveAccess(String),
// ExclusiveAccess.Transaction(ITransactionSupport, String), Transaction.CommitOnDispose(), Transaction.CanCommit.
namespace Tia.Worker.Handlers.Compat.V21
{
    internal sealed class EditTransactionsV21 : IEditTransactions
    {
        public IDisposable ExclusiveAccess(TiaPortal portal, string text) => portal.ExclusiveAccess(text);

        public IDisposable Begin(IDisposable exclusiveAccess, ProjectBase project, string undoDescription)
        {
            var ea = exclusiveAccess as ExclusiveAccess
                ?? throw new WorkerException(TiaCodes.Internal, "not an ExclusiveAccess handle");
            return ea.Transaction(project, undoDescription);
        }

        public bool CanCommit(IDisposable transaction) => ((Transaction)transaction).CanCommit;

        public void CommitOnDispose(IDisposable transaction) => ((Transaction)transaction).CommitOnDispose();
    }
}
#endif
