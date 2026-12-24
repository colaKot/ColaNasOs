import 'package:colanas_os/features/photo/photo_face_relation_graph.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  final nodes = [
    const PhotoRelationNode(id: 'a', name: '我', size: 100),
    const PhotoRelationNode(id: 'b', name: '老婆', size: 90),
    const PhotoRelationNode(id: 'c', name: '', size: 20),
    const PhotoRelationNode(id: 'd', name: '', size: 10),
  ];
  final byId = {for (final n in nodes) n.id: n};

  group('relationNeighborsOf', () {
    test('sorts all neighbors by shared photos, keeps one edge per person', () {
      final rows = relationNeighborsOf(
        centerId: 'a',
        edges: const [
          PhotoRelationEdge(a: 'a', b: 'b', photos: 3),
          PhotoRelationEdge(a: 'b', b: 'a', photos: 7),
          PhotoRelationEdge(a: 'c', b: 'a', photos: 1),
          PhotoRelationEdge(a: 'd', b: 'c', photos: 99),
        ],
        nodeOf: (id) => byId[id],
      );
      expect(rows.map((r) => r.node.id).toList(), ['b', 'c']);
      expect(rows.first.photos, 7);
    });

    test('returns every neighbor without artificial truncation', () {
      final edges = [
        for (var i = 0; i < 120; i += 1)
          PhotoRelationEdge(a: 'a', b: 'x$i', photos: i + 1),
      ];
      final map = <String, PhotoRelationNode>{
        'a': nodes[0],
        for (var i = 0; i < 120; i += 1)
          'x$i': PhotoRelationNode(id: 'x$i', name: '', size: 1),
      };
      final rows = relationNeighborsOf(
        centerId: 'a',
        edges: edges,
        nodeOf: (id) => map[id],
      );
      expect(rows.length, 120);
      expect(rows.first.photos, 120);
      expect(rows.last.photos, 1);
    });

    test('empty center returns empty list', () {
      final rows = relationNeighborsOf(
        centerId: 'nobody',
        edges: const [PhotoRelationEdge(a: 'a', b: 'b', photos: 2)],
        nodeOf: (id) => byId[id],
      );
      expect(rows, isEmpty);
    });
  });

  group('defaultRelationCenterId', () {
    test('picks the person with the highest total shared photos', () {
      final id = defaultRelationCenterId(
        nodes: nodes,
        edges: const [
          PhotoRelationEdge(a: 'a', b: 'b', photos: 10),
          PhotoRelationEdge(a: 'c', b: 'a', photos: 8),
          PhotoRelationEdge(a: 'd', b: 'b', photos: 9),
        ],
      );
      expect(id, 'b'); // b = 19, a = 18
    });

    test('empty nodes returns null', () {
      expect(
        defaultRelationCenterId(nodes: const [], edges: const []),
        isNull,
      );
    });
  });
}