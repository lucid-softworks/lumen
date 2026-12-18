import React from "react";
import { createRoot } from "react-dom/client";

function App() {
  return <h1 data-build={__BUILD_ID__}>Hello World!</h1>;
}

createRoot(document.getElementById("root")).render(<App />);
