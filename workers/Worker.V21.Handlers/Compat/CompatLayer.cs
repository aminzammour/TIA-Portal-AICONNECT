namespace Tia.Worker.Handlers.Compat
{
    /// <summary>Picks the Compat/ implementation of the compiled TIA version (compile-time, SPEC 3.4).</summary>
    internal static class CompatLayer
    {
        private static ICompatLayer _current;

        /// <summary>Created lazily: constructing it loads Openness types (the host's resolver must be installed).</summary>
        public static ICompatLayer Current => _current ?? (_current = Create());

        private static ICompatLayer Create()
        {
#if TIA_V21
            return new V21.CompatLayerV21();
#else
#error No Compat/ implementation for this TIA version yet.
#endif
        }
    }
}
