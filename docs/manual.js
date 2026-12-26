/* 交互层：所有功能在无脚本时保留可读的静态内容，这里只增强。 */
(() => {
  'use strict';

  const $ = (sel, root = document) => root.querySelector(sel);
  const $$ = (sel, root = document) => Array.from(root.querySelectorAll(sel));
  const notice = $('#notice');

  const say = (text) => {
    if (!notice) return;
    notice.textContent = '';
    window.setTimeout(() => { notice.textContent = text; }, 30);
  };

  // 逐级显示：无脚本时这些控件保持 hidden。
  const reveal = () => {
    $$('[hidden]').forEach((el) => {
      if (el.matches('#screens, #transports, .filters, [data-copy]')) el.hidden = false;
    });
  };

  const copy = async (button) => {
    const source = document.getElementById(button.dataset.copy);
    if (!source) return;
    const text = source.textContent;
    const label = button.textContent;
    try {
      if (navigator.clipboard && window.isSecureContext) {
        await navigator.clipboard.writeText(text);
      } else {
        const box = document.createElement('textarea');
        box.value = text;
        box.setAttribute('readonly', '');
        box.style.position = 'fixed';
        box.style.opacity = '0';
        document.body.appendChild(box);
        box.select();
        document.execCommand('copy');
        box.remove();
      }
      button.textContent = '已复制';
      say('已复制到剪贴板。');
    } catch {
      button.textContent = '请手动选择';
      say('浏览器阻止了剪贴板访问，请直接选择文本复制。');
    }
    window.setTimeout(() => { button.textContent = label; }, 1600);
  };

  const screens = () => {
    const image = $('#screen');
    const group = $('#screens');
    if (!image || !group) return;
    const full = $('#full-size');
    const view = $('#view-image');
    $$('button[data-img]', group).forEach((button) => {
      button.addEventListener('click', () => {
        $$('button[data-img]', group).forEach((other) => {
          other.setAttribute('aria-pressed', String(other === button));
        });
        const source = button.dataset.img;
        image.src = source;
        image.alt = button.textContent.trim() + '截图';
        image.addEventListener('load', () => {
          image.width = image.naturalWidth;
          image.height = image.naturalHeight;
        }, { once: true });
        if (full) full.href = source;
        if (view) view.href = source;
      });
    });
  };

  const transports = () => {
    const group = $('#transports');
    if (!group) return;
    const panels = $$('.connect');
    const show = (id) => {
      panels.forEach((panel) => { panel.hidden = panel.id !== id; });
      $$('button[data-panel]', group).forEach((button) => {
        button.setAttribute('aria-pressed', String(button.dataset.panel === id));
      });
    };
    $$('button[data-panel]', group).forEach((button) => {
      button.addEventListener('click', () => show(button.dataset.panel));
    });
    show($('button[data-panel][aria-pressed="true"]', group)?.dataset.panel || 'stdio');
  };

  const filters = () => {
    const query = $('#query');
    const category = $('#category');
    const reset = $('#reset');
    const count = $('#count');
    const empty = $('#empty');
    const rows = $$('table.tools tbody tr');
    if (!query || !category || !count || rows.length === 0) return;

    const apply = () => {
      const needle = query.value.trim().toLowerCase();
      const group = category.value;
      let shown = 0;
      rows.forEach((row) => {
        const cells = row.cells;
        const text = row.textContent.toLowerCase();
        const match = (!needle || text.includes(needle))
          && (!group || (cells[1] && cells[1].textContent.trim() === group));
        row.hidden = !match;
        if (match) shown += 1;
      });
      count.textContent = `共 ${rows.length} 个工具` + (shown === rows.length ? '' : `，匹配 ${shown} 个`);
      if (empty) empty.hidden = shown !== 0;
    };

    query.addEventListener('input', apply);
    category.addEventListener('change', apply);
    reset?.addEventListener('click', () => {
      query.value = '';
      category.value = '';
      apply();
      query.focus();
    });
    apply();
  };

  const start = () => {
    reveal();
    screens();
    transports();
    filters();
    $$('[data-copy]').forEach((button) => {
      button.addEventListener('click', () => { copy(button); });
    });
  };

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', start, { once: true });
  } else {
    start();
  }
})();