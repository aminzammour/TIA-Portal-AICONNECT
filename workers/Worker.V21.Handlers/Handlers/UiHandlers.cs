using System;
using System.Linq;
using Newtonsoft.Json.Linq;
using Siemens.Engineering.HW;
using Tia.Worker.Common;
using Tia.Worker.Handlers.Compat;

namespace Tia.Worker.Handlers
{
    /// <summary>
    /// <c>ui.show_in_editor</c> (docs/worker-protocol.md section 6.5, ADR-0018): opens an object of the open project in
    /// the editor of the TIA Portal user interface. Class R: nothing in the project changes. Only in a session with a
    /// user interface (launched with ui:true, or attached to a TIA Portal with UI); a headless session is refused
    /// before any Openness call with UNSUPPORTED_BY_API (<c>details.reason = "no_ui"</c>). A path whose object cannot
    /// be shown (a tag, a device item, ...) opens its nearest showable ancestor. The Openness calls are behind
    /// <see cref="IEditorUi"/> (Compat/).
    /// </summary>
    internal static class UiHandlers
    {
        public static void Register(Guard g, SessionState session)
        {
            g.Register<ShowInEditorParams, ShowInEditorResult>("ui.show_in_editor", "ui.show_in_editor",
                (p, ctx) => Show(session, ProjectHandlers.Model(session, ctx), p));
        }

        private static ShowInEditorResult Show(SessionState session, ProjectModel m, ShowInEditorParams p)
        {
            if (session.Ui != true)
                throw new WorkerException(TiaCodes.UnsupportedByApi,
                    "the TIA Portal of this session has no user interface: nothing can be shown in an editor",
                    "launch TIA Portal with tia_session(action=launch, ui=true), or attach to a TIA Portal with UI",
                    new JObject { ["reason"] = "no_ui" });
            if (p.View != null && p.View != HwViews.Device && p.View != HwViews.Network && p.View != HwViews.Topology)
                throw WorkerException.Validation("unknown view `" + p.View + "` (device, network, topology)");
            var ui = CompatLayer.Current.EditorUi;
            if (p.Path == null)
            {
                if (p.View == null)
                    throw WorkerException.Validation("give a path, or a view to open the hardware editor of the project");
                var fgHw = Before(session, ui, p);
                ui.ShowHwEditor(m.ProjectObject, p.View);
                session.Log.Info("shown hardware editor (" + p.View + ")");
                return Finish(session, ui, fgHw, new ShowInEditorResult { Kind = ShownKinds.HwEditor, View = p.View });
            }
            var at = p.Path;
            var node = m.Resolve(at);
            string kind;
            while ((kind = node.Obj == null ? null : ui.ShowableKind(node.Obj)) == null)
            {
                if (at.Count <= 1)
                    throw new WorkerException(TiaCodes.ValidationFailed,
                        "`" + p.Path + "` is not a block, tag table, PLC data type, watch / force table or device, and has no such ancestor",
                        details: new JObject { ["path"] = p.Path.ToString(), ["kind"] = node.ProtocolKind });
                at = ObjectPath.FromSegments(at.Segments.Take(at.Count - 1).ToArray());
                node = m.Resolve(at);
            }
            if (p.View != null && kind != ShownKinds.Device)
                throw WorkerException.Validation("view applies to devices only; `" + at + "` is a " + kind);
            var fg = Before(session, ui, p);
            if (p.View != null)
                ui.ShowDevice((Device)node.Obj, p.View);
            else
                ui.Show(node.Obj);
            session.Log.Info("shown in editor: " + at + " (" + kind + ")");
            return Finish(session, ui, fg, new ShowInEditorResult { Shown = at, Kind = kind, View = p.View });
        }

        /// <summary>Foreground state before the Openness call (null: the TIA process of the session is not known).</summary>
        private static ShowForeground Before(SessionState session, IEditorUi ui, ShowInEditorParams p)
        {
            if (session.TiaPid == null)
                return null;
            try
            {
                return new ShowForeground { Requested = p.Focus != false, Before = ui.IsForeground(session.TiaPid.Value) };
            }
            catch (Exception e) when (!(e is OutOfMemoryException))
            {
                session.Log.Warn("foreground check failed: " + e.Message);
                return null;
            }
        }

        /// <summary>After the Openness call: measures whether it alone brought TIA Portal to the front and, when asked
        /// (<c>focus</c>, default true), brings it there (ADR-0018 amendment 2026-12-15). Never fails the show.</summary>
        private static ShowInEditorResult Finish(SessionState session, IEditorUi ui, ShowForeground f, ShowInEditorResult r)
        {
            if (f == null)
                return r;
            try
            {
                var pid = session.TiaPid.Value;
                // TIA activates its window asynchronously: give it a moment when the caller wants the front anyway.
                f.AfterShow = f.Requested ? ui.WaitForeground(pid, 400) : ui.IsForeground(pid);
                if (f.Requested)
                    ui.BringToFront(pid, f);
                else
                    f.Focused = f.AfterShow;
                if (f.Focused && f.Method == "already" && f.AfterShow)
                    f.Method = f.Before ? "already" : "show_in_editor";
                session.Log.Info("foreground: before=" + f.Before + " after_show=" + f.AfterShow + " focused=" + f.Focused +
                                 " method=" + (f.Method ?? "-") + (f.Reason != null ? " reason=" + f.Reason : ""));
                r.Focused = f.Focused;
                r.Foreground = f;
            }
            catch (Exception e) when (!(e is OutOfMemoryException))
            {
                session.Log.Warn("bringing TIA Portal to the front failed: " + e.Message);
                r.Focused = false;
                f.Reason = "bringing TIA Portal to the front failed: " + e.Message;
                r.Foreground = f;
            }
            return r;
        }
    }
}
