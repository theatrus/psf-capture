import { describe, expect, it } from 'vitest';
import { pairingLink } from './pairing';

const code = { code: 'c0de', seconds: 300, address: 'http://192.168.1.20:7340/' };
const page = (url: string) => new URL(url);

describe('pairingLink', () => {
  it('uses the daemon’s own address for a page on its computer', () => {
    for (const local of ['http://127.0.0.1:7340/', 'http://localhost:5173/', 'http://[::1]:7340/']) {
      expect(pairingLink(code, page(local))).toBe('http://192.168.1.20:7340/#/pair/c0de');
    }
    expect(pairingLink({ ...code, address: null }, page('http://127.0.0.1:7340/'))).toBeNull();
  });

  it('keeps the address the page came from, path and all', () => {
    expect(pairingLink(code, page('https://rig.example/one/?x=1#/devices'))).toBe('https://rig.example/one/#/pair/c0de');
    expect(pairingLink({ ...code, address: null }, page('http://10.0.0.5:7340/'))).toBe('http://10.0.0.5:7340/#/pair/c0de');
  });
});
