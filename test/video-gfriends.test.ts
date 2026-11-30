import assert from 'node:assert/strict';
import test, { describe } from 'node:test';
import {
  collectGfriendsHits,
  gfriendsUrlOf,
  pickGfriendsHit,
} from '../src/modules/video/actor-avatars-gfriends';

const TREE = JSON.stringify({
  Content: {
    'z-ラグジュTV': {
      '黒瀬萌衣.jpg': 'AI-Fix-黒瀬萌衣.jpg?t=1607433809',
      '黒川さりな.jpg': '黒川さりな.jpg?t=1607433809',
      '黒サリ.jpg': '黒川さりな.jpg?t=1607433809',
      '深田結梨.jpg': '深田結梨.jpg?t=1658331477',
    },
    'x-改名前': {
      '深田結梨.jpg': '浅田結梨.jpg?t=1698794133',
    },
    'y-同名': {
      '佐藤あ.jpg': '佐藤あ(別).jpg?t=1',
      '佐藤あ(別).jpg': '佐藤あ(別).jpg?t=1',
    },
  },
  Information: { TotalNum: 4 },
});

describe('video · GFriends 头像源', () => {
  test('别名（显示名不是本名）也能按本名命中', () => {
    const hits = collectGfriendsHits(TREE, new Set(['黒川さりな']));
    const hit = pickGfriendsHit([...hits.values()].flat(), '黒川さりな');
    assert.equal(hit?.file, '黒川さりな.jpg');
  });

  test('旧字 / 异体字按 actorKey 归一后再匹配（亜 → 亚）', () => {
    const tree = JSON.stringify({
      Content: { g: { '三上悠亜.jpg': '三上悠亜.jpg?t=9' } },
    });
    const hits = collectGfriendsHits(tree, new Set(['三上悠亚']));
    assert.equal([...hits.values()].flat().length, 1);
  });

  test('原图优先于 AI 放大版；同款取 ?t= 最新的', () => {
    const hits = [
      { group: 'g', file: 'AI-Fix-a.jpg', t: '200' },
      { group: 'g', file: 'a.jpg', t: '100' },
      { group: 'g', file: 'a.jpg', t: '300' },
    ];
    assert.equal(pickGfriendsHit(hits, 'a')?.t, '300');
    // 只有 AI 版时才退回 AI 版
    const onlyAi = [{ group: 'g', file: 'AI-Fix-a.jpg', t: '5' }];
    assert.equal(pickGfriendsHit(onlyAi, 'a')?.file, 'AI-Fix-a.jpg');
  });

  test('同名不同人：文件名和自己对不上就放弃，不贴错脸', () => {
    const hits = [
      { group: 'g1', file: '佐藤あ(別).jpg', t: '1' },
      { group: 'g2', file: '佐藤あ(別2).jpg', t: '2' },
    ];
    assert.equal(pickGfriendsHit(hits, '佐藤あ'), null);
  });

  test('一个名字落到多个文件名时，取与自己同名的那份', () => {
    const hits = [
      { group: 'g1', file: '深田結梨.jpg', t: '1' },
      { group: 'g2', file: '浅田結梨.jpg', t: '9' },
    ];
    assert.equal(pickGfriendsHit(hits, '深田結梨')?.file, '深田結梨.jpg');
  });

  test('地址按路径段编码（分组与文件名都可能带日文 / 括号 / 星号）', () => {
    const url = gfriendsUrlOf({ group: '☆組', file: 'a(1).jpg', t: '17' });
    assert.equal(
      url,
      'https://raw.githubusercontent.com/gfriends/gfriends/master/Content/%E2%98%86%E7%B5%84/a(1).jpg?t=17',
    );
  });
});
