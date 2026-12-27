import { Component, Suspense, type ReactNode } from "react";

type Props = {
  children: ReactNode;
  background?: boolean;
  loading?: ReactNode;
  unavailable?: ReactNode;
  onFailure?: () => void;
};

// Keep the app shell, exit bridge and sibling queues mounted if a route import
// rejects. React caches that rejection. Never reload over unsaved work.
export class WorkspaceBoundary extends Component<Props> {
  state = { failed: false };

  static getDerivedStateFromError() {
    return { failed: true };
  }

  componentDidCatch() {
    this.props.onFailure?.();
  }

  render() {
    const { background, children } = this.props;
    if (this.state.failed) {
      return background ? null : this.props.unavailable ?? (
        <p role="alert">
          This workspace couldn’t load. You can use other workspaces.
          Save your work and finish pending downloads before restarting LinkedVault.
        </p>
      );
    }
    return (
      <Suspense fallback={background ? null : this.props.loading ?? <p role="status">Loading workspace…</p>}>
        {children}
      </Suspense>
    );
  }
}
