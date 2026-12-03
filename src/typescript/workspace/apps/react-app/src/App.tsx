import React from 'react';
import './agGridRuntime';
import './App.css';
import { Connection } from './connection';
import { useObservable } from '@workspace/ui-platform';
import { Header } from './views/Header';
import { FeedControls } from './views/FeedControls';

function App() {
  const connection = React.useMemo(() => new Connection(), []);

  React.useEffect(() => {
    void connection.connect();

    const disposeOnPageHide = () => {
      console.info('[book] UI page is unloading; disposing subscriptions');
      connection.dispose();
    };
    window.addEventListener('pagehide', disposeOnPageHide);

    return () => {
      window.removeEventListener('pagehide', disposeOnPageHide);
      connection.dispose();
    };
  }, [connection]);

  const state$ = useObservable(connection?.connection_state, 'connecting', [
    connection,
  ]);
  const error$ = useObservable(connection?.error_message, undefined, [
    connection,
  ]);
  const insightsState$ = useObservable(
    connection?.insights_connection_state,
    'connecting',
    [connection],
  );
  const insightsError$ = useObservable(
    connection?.insights_error_message,
    undefined,
    [connection],
  );

  return (
    <main className="terminal">
      <Header
        error$={error$}
        state$={state$}
        feedUrl={connection?.url ?? ''}
        insightsState$={insightsState$}
        insightsError$={insightsError$}
        showInsights
      />
      <FeedControls connection={connection} connectionState={state$} />
    </main>
  );
}
export default App;
