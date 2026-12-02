import type { Metadata } from 'next';

export const metadata: Metadata = {
  title: 'Run apps at full speed on iPhone and iPad',
  description: 'How WaOS signs the apps you get, and how it runs them without your certificate.',
};

/** The page WaOS's "Run slowly?" question opens with Learn More. */
export default function FullSpeedHelp() {
  return (
    <main className="prose mx-auto w-full max-w-2xl px-6 py-16">
      <h1>Run apps at full speed on iPhone and iPad</h1>
      <p>
        iOS runs an app&apos;s code only once it is signed. WaOS signs the apps you get with your
        developer certificate, the one AltStore or SideStore used to install WaOS.
      </p>
      <p>
        <strong>Get your certificate:</strong> install WaOS with AltStore or SideStore, then open
        an app in WaOS. WaOS asks AltStore or SideStore for the certificate.
      </p>
      <p>
        <strong>Without it:</strong> WaOS can still run apps interpreted, many times slower. Turn
        this on or off in Settings › General › Run apps interpreted.
      </p>
    </main>
  );
}
