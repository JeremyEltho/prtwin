import './globals.css';
import Link from 'next/link';
import type { ReactNode } from 'react';

export const metadata = { title: 'PRTwin', description: 'Per PR environments and replay results' };

export default function RootLayout({ children }: { children: ReactNode }) {
  return (
    <html lang="en">
      <body>
        <p>
          <b>PRTwin</b> | <Link href="/">overview</Link> | <Link href="/runs">runs</Link> | <Link href="/envs">envs</Link>
        </p>
        <hr />
        {children}
      </body>
    </html>
  );
}
