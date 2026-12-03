import SwiftUI
import SottyClientCore

@main struct SottyApp: App {
    @State private var model = AppModel(backend: {
        let backend = DirectBackend()
        backend.replicaVersion = RustReplica.version
        backend.makeReplica = { RustReplica() }
        return backend
    }())
    @Environment(\.scenePhase) private var scenePhase
    var body: some Scene {
        WindowGroup {
            RootView(model: model).onChange(of: scenePhase) { _, phase in
                // Never keep a control lease or connection in the background; reconnecting is explicit.
                if phase == .background { model.disconnect() }
            }
        }
    }
}

struct RootView: View {
    @Bindable var model: AppModel
    var body: some View {
        TabView(selection: $model.rootTab) {
            TabsView(model: model)
                .tabItem { Label("Tabs", systemImage: "terminal") }.tag(RootTab.tabs)
            MacsView(model: model)
                .tabItem { Label("Macs", systemImage: "desktopcomputer") }.tag(RootTab.macs)
            SettingsView(model: model)
                .tabItem { Label("Settings", systemImage: "gearshape") }.tag(RootTab.settings)
        }
        .tint(Theme.accent)
        .preferredColorScheme(.dark)
        .sheet(isPresented: $model.showPairing) { PairingView(model: model) }
        .fullScreenCover(isPresented: $model.showScanner) { PairingScanner(model: model) }
        .onChange(of: model.backend.catalog.fonts) { model.fontsChanged() }
        .onChange(of: model.fonts.cached) { model.fontsChanged() }
        .onChange(of: model.backend.tabEvent) { _, event in model.handle(event) }
        .onChange(of: model.tabListVisible, initial: true) { _, visible in model.backend.tabListVisible(visible) }
    }
}
