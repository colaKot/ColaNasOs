import assert from 'node:assert/strict';
import test, { describe } from 'node:test';

import { dropRepeatedEvents, fingerprintOf, isSameEvent, type NewsItem } from '../src/modules/blog/news';

/**
 * 2026-11-30 用户反馈的两个重复：
 *   1. 「GPT-6 产出蛋白质」连续好几天都播 —— 跨天去重从 11-26 上线起就没生效
 *      （`recentNews` 用毫秒去比 `created_at` 的秒，永远命中 0 行）；
 *   2. 当天的「SpaceX 否认伊朗用星链攻击美军」在国际综合和国外财经各播一遍 ——
 *      8 类合并成 3 组并行改写，组间看不到对方，抓取阶段的去重也判不出这种
 *      「同一事件、不同角度」的标题。
 *
 * 这里的用例全部取自那两期的真实标题，阈值不能随便放松：
 * 同一天的「云南选莫高义」和「河北选罗文」字符级重合 0.44，
 * 比上面那条真重复（0.57）还低，靠字面是分不开的。
 */

function item(title: string, link = '', key = 'worldGeneral'): NewsItem {
  return {
    key: key as NewsItem['key'],
    spoken: '国际综合新闻',
    title,
    summary: '',
    link,
    source: 'test',
    published: null,
  };
}

describe('isSameEvent', () => {
  test('同一链接（跨天同一篇）直接判重', () => {
    const a = fingerprintOf('某标题', 'https://openai.com/index/gpt-6-models/#top');
    const b = fingerprintOf('完全不同的写法', 'https://openai.com/index/gpt-6-models');
    assert.equal(isSameEvent(a, b), true);
  });

  test('同一事件不同角度：SpaceX / 星链 / 伊朗（字面只重合 0.57）', () => {
    const a = fingerprintOf('SpaceX否认华盛顿邮报所称伊朗用星链攻击美军的报道');
    const b = fingerprintOf('SpaceX否认伊朗用星链对抗美军报道并要求撤稿');
    assert.equal(isSameEvent(a, b), true);
  });

  test('同模板不同事件：省委换届（0.44，无共享专名）不能判重', () => {
    const a = fingerprintOf('新一届云南省委领导班子选举产生莫高义当选省委书记');
    const b = fingerprintOf('罗文当选河北省委书记');
    assert.equal(isSameEvent(a, b), false);
  });

  test('同一主体、字面不足半数：OpenAI 反诉苹果的两条报道各自成立', () => {
    const a = fingerprintOf('OpenAI的反诉称苹果非法压榨供应商');
    const b = fingerprintOf('OpenAI反诉苹果涉嫌窃取商业机密');
    assert.equal(isSameEvent(a, b), false);
  });

  test('泛词不算专名：两条都带 AI 不能因此判重', () => {
    const a = fingerprintOf('AI 芯片出口新规落地');
    const b = fingerprintOf('AI 教育产品进校园');
    assert.equal(isSameEvent(a, b), false);
  });
});

describe('dropRepeatedEvents', () => {
  test('跨天：近 7 天播过的不再进本期', () => {
    const gpt = item(
      'GPT-6模型展示内在蛋白质设计能力',
      'https://openai.com/index/gpt-6-models-demonstrate-intrinsic-protein-design-capabilities',
      'worldAi',
    );
    const kept = dropRepeatedEvents([item('今天的新新闻'), gpt], [
      { title: 'GPT-6模型展示内在蛋白质设计能力', link: gpt.link },
    ]);
    assert.equal(kept.length, 1);
    assert.equal(kept[0].title, '今天的新新闻');
  });

  test('跨天：同一事件但换了标题、甚至没有链接，也能认出来', () => {
    const kept = dropRepeatedEvents([item('OpenAI称GPT-6展示内在蛋白质设计能力，五个靶标有结合')], [
      { title: 'GPT-6模型展示内在蛋白质设计能力', link: '' },
    ]);
    assert.equal(kept.length, 0);
  });

  test('本期内部：跨类别同事件只留先出现的那条', () => {
    const items = [
      item('SpaceX否认华盛顿邮报所称伊朗用星链攻击美军的报道', 'https://a.example/1', 'worldGeneral'),
      item('优派便携显示器开售', 'https://a.example/2', 'domesticTech'),
      item('SpaceX否认伊朗用星链对抗美军报道并要求撤稿', 'https://b.example/3', 'worldFinance'),
    ];
    const kept = dropRepeatedEvents(items);
    assert.deepEqual(
      kept.map((k) => k.title),
      ['SpaceX否认华盛顿邮报所称伊朗用星链攻击美军的报道', '优派便携显示器开售'],
    );
  });

  test('不误杀：同模板不同省份、同主体不同官司都保留', () => {
    const items = [
      item('新一届云南省委领导班子选举产生莫高义当选省委书记', 'https://a/1'),
      item('罗文当选河北省委书记', 'https://a/2'),
      item('OpenAI的反诉称苹果非法压榨供应商', 'https://a/3'),
      item('OpenAI反诉苹果涉嫌窃取商业机密', 'https://a/4'),
    ];
    assert.equal(dropRepeatedEvents(items).length, 4);
  });

  test('没有标题也没有链接的素材不参与判重（宁可留着）', () => {
    const blank = item('');
    assert.equal(dropRepeatedEvents([blank, blank]).length, 2);
  });
});
