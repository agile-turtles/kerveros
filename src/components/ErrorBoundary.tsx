// SPDX-License-Identifier: GPL-3.0-or-later
import { Component } from "react";
import type { ErrorInfo, ReactNode } from "react";

interface Props {
  children: ReactNode;
  /** Disconnects the engine and returns to the setup screen. */
  onDisconnect?: () => void;
}

interface State {
  hasError: boolean;
  error: Error | null;
}

export class ErrorBoundary extends Component<Props, State> {
  state: State = { hasError: false, error: null };

  static getDerivedStateFromError(error: Error): State {
    return { hasError: true, error };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    console.error("[kerveros] Uncaught error:", error, info.componentStack);
  }

  // "Try again" only re-renders; "Disconnect" also stops the engine.
  handleRetry = () => {
    this.setState({ hasError: false, error: null });
  };

  handleDisconnect = () => {
    this.setState({ hasError: false, error: null });
    this.props.onDisconnect?.();
  };

  render() {
    if (this.state.hasError) {
      return (
        <div className="flex min-h-screen flex-col items-center justify-center gap-4 p-8 text-center">
          <div className="inline-flex items-center justify-center w-12 h-12 rounded-2xl bg-destructive/10 text-destructive text-xl font-bold">
            !
          </div>
          <h2 className="text-lg font-semibold">Something went wrong</h2>
          <p className="text-sm text-muted-foreground max-w-md">
            {this.state.error?.message || "An unexpected error occurred."}
          </p>
          <div className="flex gap-2">
            <button
              onClick={this.handleRetry}
              className="px-4 py-2 text-sm rounded-md bg-primary text-primary-foreground hover:opacity-90"
            >
              Try again
            </button>
            {this.props.onDisconnect && (
              <button
                onClick={this.handleDisconnect}
                className="px-4 py-2 text-sm rounded-md border hover:bg-muted"
              >
                Disconnect & reconnect
              </button>
            )}
          </div>
        </div>
      );
    }

    return this.props.children;
  }
}
