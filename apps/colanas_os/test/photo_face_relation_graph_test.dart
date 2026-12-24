import 'package:colanas_os/features/photo/photo_face_relation_graph.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  group('PhotoRelationLayout', () {
    test('keeps every node, including isolated people, inside the world', () {
      final nodes = [
        for (var i = 0; i < 143; i += 1)
          PhotoRelationNode(
            id: 'n$i',
            name: i.isEven ? '人物$i' : '',
            size: i + 1,
          ),
      ];
      final edges = <PhotoRelationEdge>[
        for (var i = 0; i < 142; i += 1)
          PhotoRelationEdge(a: 'n$i', b: 'n${i + 1}', photos: i + 1),
        const PhotoRelationEdge(a: 'n0', b: 'n4', photos: 50),
      ];
      final layout = PhotoRelationLayout.compute(nodes: nodes, edges: edges);

      expect(layout.positions.length, nodes.length);
      for (final node in nodes) {
        final p = layout.positions[node.id]!;
        expect(p.dx.isFinite, isTrue);
        expect(p.dy.isFinite, isTrue);
        expect(p.dx, inInclusiveRange(0, PhotoRelationLayout.worldSize.width));
        expect(p.dy, inInclusiveRange(0, PhotoRelationLayout.worldSize.height));
      }
      expect(layout.degree['n0'], 2);
      expect(layout.degree['n70'], 2);
    });

    test('is deterministic for the same input', () {
      final nodes = [
        for (var i = 0; i < 12; i += 1)
          PhotoRelationNode(id: 'p$i', name: '', size: 1),
      ];
      final edges = [
        for (var i = 0; i < 11; i += 1)
          PhotoRelationEdge(a: 'p$i', b: 'p${i + 1}', photos: i + 1),
      ];
      final a = PhotoRelationLayout.compute(nodes: nodes, edges: edges);
      final b = PhotoRelationLayout.compute(
        nodes: nodes.reversed.toList(),
        edges: edges.reversed.toList(),
      );
      for (final node in nodes) {
        expect(
          (a.positions[node.id]! - b.positions[node.id]!).distance,
          closeTo(0, 1e-6),
        );
      }
    });

    test('empty input does not throw', () {
      final layout = PhotoRelationLayout.compute(
        nodes: const [],
        edges: const [],
      );
      expect(layout.positions, isEmpty);
      expect(layout.degree, isEmpty);
    });
  });
}
