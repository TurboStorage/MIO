// The Drive profile reports view on its own, for a fixture check (scripts/driveReportsCheck.mjs). The check answers the view's
// two backend calls (archive_percentile_report, compare_fresh_vs_used) through window.__TAURI_INTERNALS__ with the backend's
// own output for fixture drive_profile.json files; nothing else in the app is loaded.
import { createRoot } from "react-dom/client";
import DriveReportsView from "../../src/components/charts/DriveReportsView";
import "../../src/styles.css";
createRoot(document.getElementById("root")!).render(<DriveReportsView />);
