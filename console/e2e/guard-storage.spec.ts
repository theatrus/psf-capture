import { expect, test } from '@playwright/test';

// Only registered by the isolated simulator in tools/check_guard_plan.py.
const url = process.env.PSF_TEST_STORAGE_URL;
if (url) {
  test('select confirmed Guard copies and cancel without changing the files', async ({ page, request }) => {
    expect(new URL(url).hostname).toBe('127.0.0.1');
    const api = url + '/api/v1';
    const report = (await (await request.get(api + '/report')).json()).data;
    expect(report.devices.map((d: { backend: string }) => d.backend)).toEqual(Array(5).fill('simulator'));
    const [first, second, third, newest] = JSON.parse(process.env.PSF_TEST_STORAGE_IDS!);
    await page.goto(url);
    if (process.env.PSF_TEST_STORAGE_PENDING === '1') {
      const alert = page.getByRole('region', { name: 'Restart' });
      await expect(alert).toContainText(`Interrupted removal · #${first}`);
      await alert.getByRole('link', { name: 'Check copy' }).click();
      const panel = page.getByRole('region', { name: 'Interrupted removal' });
      await expect(panel).toContainText(`Check removal · #${first}`);
      await expect(panel.getByRole('button', { name: 'Recheck' })).toBeEnabled();
      await expect(page.getByRole('button', { name: 'Remove local' })).toHaveCount(0);
      expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1);
      return;
    }
    await page.getByRole('link', { name: 'Setup', exact: true }).click();
    await page.getByRole('link', { name: 'Plan', exact: true }).click();
    await page.getByText('Local copies', { exact: true }).click();
    const panel = page.locator('.upload-storage');
    const button = (name: string) => panel.getByRole('button', { name, exact: true });
    const select = (id: number) => panel.getByRole('checkbox', { name: `Select #${id}`, exact: true });
    const fits = async () => {
      const overflow = await page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
      expect(overflow).toBeLessThanOrEqual(1);
      for (const item of await panel.getByRole('button').all()) {
        const rect = await item.boundingBox();
        expect(rect?.x).toBeGreaterThanOrEqual(0);
        expect(rect!.x + rect!.width).toBeLessThanOrEqual(page.viewportSize()!.width + 1);
      }
    };
    const keep = panel.getByRole('combobox', { name: 'Keep' });
    await expect(keep).toHaveValue('7');
    await keep.selectOption('0');
    await expect(button('Review')).toHaveCount(0);
    await expect(keep).toBeEnabled();
    await keep.selectOption('7');
    await button('Review').click();
    await expect(panel.getByRole('checkbox')).toHaveCount(3);
    await expect(select(newest)).toHaveCount(0);
    const box = await select(first).boundingBox();
    expect(box?.width).toBeLessThanOrEqual(24);
    expect(box?.height).toBeGreaterThanOrEqual(16);
    await expect(button('Remove selected')).toBeDisabled();
    await button('Select all').click();
    await expect(select(third)).toBeChecked();
    await button('Clear').click();
    await select(first).check();
    await select(second).check();
    await expect(panel.getByText(/2 frames ·/)).toBeVisible();
    await fits();
    await button('Remove selected').click();
    await expect(panel.getByRole('heading', { name: /Remove 2 frames/ })).toBeVisible();
    await expect(button('Remove local')).toBeEnabled();
    await fits();
    await button('Cancel').click();
    await expect(button('Remove local')).toHaveCount(0);
    await expect(select(first)).toBeChecked();
    const rows = (await (await request.get(api + '/captures')).json()).data;
    expect(rows).toHaveLength(4);
  });
}
