import { Component, type ErrorInfo, type ReactNode } from "react";

/** Contains render/lifecycle failures; async callbacks must still handle their own errors. */
export default class ErrorBoundary extends Component<{ children: ReactNode; name: string }, { error: Error | null; attempt: number }> {
  state = { error: null as Error | null, attempt: 0 };
  static getDerivedStateFromError(error: Error) { return { error }; }
  componentDidCatch(error: Error, info: ErrorInfo) {
    console.error(`${this.props.name} crashed`, error, info.componentStack);
  }
  render() {
    if (this.state.error) return (
      <div className="view-error" role="alert" data-view-error>
        <h2>{this.props.name} crashed</h2>
        <p>Reload this view to try again.</p>
        <pre>{this.state.error.message}</pre>
        <button className="btn" onClick={() => this.setState(s => ({ error: null, attempt: s.attempt + 1 }))}>Reload view</button>
      </div>
    );
    return <div key={this.state.attempt} style={{ display: "contents" }}>{this.props.children}</div>;
  }
}
