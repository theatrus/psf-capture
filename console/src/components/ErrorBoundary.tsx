import { Component, type ReactNode } from 'react';

interface Props {
  children: ReactNode;
  /** What to show in place of children that crashed. */
  fallback: (error: unknown, retry: () => void) => ReactNode;
}

/**
 * Contains a crash. Without one, React takes the whole console off the
 * screen when any part of it throws while drawing, and Stop goes with it.
 */
export default class ErrorBoundary extends Component<Props, { error: unknown; failed: boolean }> {
  state = { error: null as unknown, failed: false };

  static getDerivedStateFromError(error: unknown) {
    return { error, failed: true };
  }

  private retry = () => this.setState({ error: null, failed: false });

  render() {
    return this.state.failed ? this.props.fallback(this.state.error, this.retry) : this.props.children;
  }
}
