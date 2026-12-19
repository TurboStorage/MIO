import React, { useState } from "react";
import { createRoot } from "react-dom/client";
import ErrorBoundary from "../../src/components/ErrorBoundary";
import "../../src/styles.css";
function View() {
  const [crash, setCrash] = useState(false);
  if (crash) throw new Error("Fixture render failure");
  return <button onClick={() => setCrash(true)}>Crash fixture view</button>;
}
createRoot(document.getElementById("root")!).render(<ErrorBoundary name="Fixture app"><nav>Navigation remains available</nav><ErrorBoundary name="Fixture view"><View /></ErrorBoundary></ErrorBoundary>);
