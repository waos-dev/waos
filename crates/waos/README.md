# waos

WaOS, the whole: it opens the services (the apps installed and every change to them, what the user lets each app use, the package sources, each app's activity and its own folders) over the stores it is handed, starts the engine (`waos-engine`) over the shell it is handed, and owns the app instances, what runs. The WaOS app calls `WaOS::start` and shows it.
