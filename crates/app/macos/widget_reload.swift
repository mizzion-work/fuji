// Linked into the fuji binary by build.rs (macOS only): lets Rust ask
// WidgetKit to reload Fuji's widgets after it wrote widget.json
// (src/widgets.rs). WidgetCenter has no Objective-C or C API.
import WidgetKit

@_cdecl("fuji_reload_widgets")
public func fujiReloadWidgets() {
    if #available(macOS 11.0, *) {
        WidgetCenter.shared.reloadAllTimelines()
    }
}
