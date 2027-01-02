"""The two messages of flagd.sync.v1 that are used, described here instead of generated.

Generated code fixes the version of protobuf that an application may have. The test
`test_source.py` compares this with sync.proto of the contract.
"""

from google.protobuf import descriptor_pb2, descriptor_pool, message_factory, struct_pb2

METHOD = "/flagd.sync.v1.FlagSyncService/SyncFlags"

_Field = descriptor_pb2.FieldDescriptorProto


def _messages():
    # A package of its own: a flagd provider in the same process has `flagd.sync.v1`.
    file = descriptor_pb2.FileDescriptorProto(
        name="biatec_feature_provider/sync.proto", package="biatec_feature.sync", syntax="proto3"
    )
    file.dependency.append(struct_pb2.DESCRIPTOR.name)
    request = file.message_type.add(name="SyncFlagsRequest")
    for number, name in enumerate(("provider_id", "selector"), start=1):
        request.field.add(name=name, number=number, type=_Field.TYPE_STRING, label=_Field.LABEL_OPTIONAL)
    response = file.message_type.add(name="SyncFlagsResponse")
    response.field.add(
        name="flag_configuration", number=1, type=_Field.TYPE_STRING, label=_Field.LABEL_OPTIONAL
    )
    response.field.add(
        name="sync_context",
        number=2,
        type=_Field.TYPE_MESSAGE,
        type_name=".google.protobuf.Struct",
        label=_Field.LABEL_OPTIONAL,
    )
    pool = descriptor_pool.Default()
    added = pool.AddSerializedFile(file.SerializeToString())
    # Older runtimes return nothing from AddSerializedFile.
    added = added or pool.FindFileByName(file.name)
    return (
        message_factory.GetMessageClass(added.message_types_by_name["SyncFlagsRequest"]),
        message_factory.GetMessageClass(added.message_types_by_name["SyncFlagsResponse"]),
    )


SyncFlagsRequest, SyncFlagsResponse = _messages()
